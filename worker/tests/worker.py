"""Drive an installed or staged daemon over its actual station protocol."""

import array
import contextlib
import fcntl
import io
import json
import os
import pwd
import socket
import struct
import subprocess
import sys
import sysconfig
import tempfile
import time
import uuid
import wave
from pathlib import Path

SEALS = fcntl.F_SEAL_SEAL | fcntl.F_SEAL_WRITE | fcntl.F_SEAL_GROW | fcntl.F_SEAL_SHRINK
STATION = str(uuid.uuid4())
CATALOG = str(uuid.uuid4())


def send(peer, item):
    data = json.dumps(item).encode()
    peer.sendall(struct.pack(">I", len(data)) + data)


def read(peer):
    size = struct.unpack(">I", peer.recv(4, socket.MSG_WAITALL))[0]
    assert 0 < size <= 65536
    return json.loads(peer.recv(size, socket.MSG_WAITALL))


def require_test_providers(pid):
    # The caller chooses the candidate fixture or the installed adapters.
    # In either case the media library must come from the native package.
    if os.environ.get("RPTADV_CHECK_WORKER_LIBRARIES") != "1":
        return
    directory = Path(os.environ["RPTADV_ADAPTER_DIR"])
    mapped = set()
    for line in Path(f"/proc/{pid}/maps").read_text().splitlines():
        fields = line.split(maxsplit=5)
        if len(fields) == 6 and fields[5].startswith("/"):
            mapped.add(Path(fields[5]))
    native = Path("/usr/lib") / sysconfig.get_config_var("MULTIARCH")
    for prefix, library in (
        ("librptadvmedia.so", native / "librptadvmedia.so.1"),
        ("librptadv_file_adapter.so", directory / "librptadv_file_adapter.so.2"),
        ("librptadv_speech_adapter.so", directory / "librptadv_speech_adapter.so.2"),
    ):
        expected = library.resolve(strict=True)
        selected = {path for path in mapped if path.name.startswith(prefix)}
        assert selected == {expected}, (prefix, selected)


@contextlib.contextmanager
def worker(abstract=False, state=None):
    user = pwd.getpwuid(os.geteuid()).pw_name
    voice = os.environ.get(
        "RPTADV_VOICE", "/usr/share/rpt-advanced/voices/amy-low/amy-low.sherpa.onnx"
    )
    with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as ready:
        address = f"@rpt-{uuid.uuid4()}" if abstract else "notify"
        ready.bind(address.replace("@", "\x00"))
        ready.settimeout(10)
        environment = {**os.environ, "NOTIFY_SOCKET": address}
        environment.pop("STATE_DIRECTORY", None)
        if state is not None:
            environment["STATE_DIRECTORY"] = str(state)
        proc = subprocess.Popen(
            [sys.argv[1], user, "service", voice],
            env=environment,
        )
        try:
            assert ready.recv(1024) == b"READY=1"
            assert os.stat("service").st_mode & 0o777 == 0o660
            require_test_providers(proc.pid)
            yield proc
        finally:
            proc.terminate()
            proc.wait(timeout=5)
            Path("notify").unlink(missing_ok=True)
            Path("service").unlink(missing_ok=True)


def connect():
    peer = socket.socket(socket.AF_UNIX)
    peer.settimeout(100)
    peer.connect("service")
    send(peer, {"versions": [1]})
    assert read(peer) == {"version": 1}
    grant = read(peer)
    assert uuid.UUID(grant["worker"]).version == 4
    return peer, {
        **grant,
        "job": str(uuid.uuid4()),
        "station": STATION,
        "catalog": CATALOG,
        "deadline_ms": time.monotonic_ns() // 1_000_000 + 95_000,
    }


def response(peer, grant, status):
    reply = read(peer)
    assert all(reply[key] == value for key, value in grant.items())
    assert reply["status"] == status, reply
    if status != "ready":
        assert not peer.recv(1)
        return None
    mark, messages, flags, _ = peer.recvmsg(1, socket.CMSG_SPACE(4))
    assert mark == b"P" and not flags
    ((level, kind, payload),) = messages
    assert (level, kind) == (socket.SOL_SOCKET, socket.SCM_RIGHTS)
    with os.fdopen(struct.unpack("i", payload)[0], "rb") as audio:
        assert fcntl.fcntl(audio, fcntl.F_GET_SEALS) & SEALS == SEALS
        assert audio.tell() == 0
        chunk = audio.read()
    assert not peer.recv(1)
    assert len(chunk) == 4 * reply["samples"]
    pcm = array.array("f", chunk)
    assert all(abs(v) <= 1 for v in pcm)
    return reply["rate"], pcm


def wave_file():
    audio = io.BytesIO()
    with wave.open(audio, "wb") as writer:
        writer.setparams((1, 2, 8000, 4, "NONE", ""))
        writer.writeframes(struct.pack("<hhhh", 0, 8192, -16384, 4096))
    return audio.getvalue()


def submit_file(data, sealed=True, copies=1, tag=b"F", uploaded=True):
    peer, grant = connect()
    with (
        peer,
        os.fdopen(
            os.memfd_create("test-input", os.MFD_CLOEXEC | os.MFD_ALLOW_SEALING), "wb"
        ) as sound,
    ):
        sound.write(data)
        sound.flush()
        if sealed:
            fcntl.fcntl(sound, fcntl.F_ADD_SEALS, SEALS)
        send(
            peer,
            {**grant, "source": {"file": {"bytes": len(data), "uploaded": uploaded}}},
        )
        rights = array.array("i", [sound.fileno()] * copies)
        peer.sendmsg([tag], [(socket.SOL_SOCKET, socket.SCM_RIGHTS, rights)])
        if not sealed or copies != 1 or tag != b"F":
            assert not peer.recv(1)
            return
        if data != wave_file():
            response(peer, grant, "failed")
            return
        rate, samples = response(peer, grant, "ready")
        assert rate == 8000
        assert list(samples) == [0.0, 0.25, -0.5, 0.125]


def speech(prewarm=False, text="Station ready.", level=0):
    return {
        "speech": {
            "text": text,
            "speed_percent": 100,
            "level_db": level,
            "prewarm": prewarm,
        }
    }


def require_speech_refusal(request, stream=False):
    peer, grant = connect()
    with peer:
        send(peer, {**grant, "stream": stream, "source": request})
        assert read(peer) == {**grant, "status": "unavailable"}
        assert not peer.recv(1)


def general_boundary(state):
    with worker(state=state) as proc:
        require_speech_refusal(speech(True))
        require_speech_refusal(speech())
        require_speech_refusal(speech(level=-6))
        request = speech()
        request["speech"]["literal"] = True
        require_speech_refusal(request)
        require_speech_refusal(request, stream=True)
        submit_file(wave_file())
        assert proc.poll() is None
    assert proc.returncode == 0
    assert not (state / "speech-cache").exists()
    print("PASS general service refuses speech, still decodes sealed audio")


def run(state):
    general_boundary(state)
    with worker(state=state) as proc:
        submit_file(wave_file())
        submit_file(wave_file(), uploaded=False)
        submit_file(b"corrupt")
        submit_file(wave_file())
        baseline = len(list(Path(f"/proc/{proc.pid}/fd").iterdir()))
        for _ in range(4):
            submit_file(wave_file(), sealed=False)
            submit_file(wave_file(), copies=2)
            submit_file(wave_file(), copies=30)
            submit_file(wave_file(), tag=b"X")
        assert len(list(Path(f"/proc/{proc.pid}/fd").iterdir())) <= baseline
        print(
            "PASS sealed local file and upload, exact source PCM, invalid and surplus FD retirement"
        )
        # Keep a grant live without passing the final descriptor. Losing the
        # general service must retire this connection without a ready reply.
        peer, grant = connect()
        with peer:
            source = {"file": {"bytes": len(wave_file()), "uploaded": True}}
            send(peer, {**grant, "source": source})
            proc.kill()
            proc.wait(timeout=5)
            with contextlib.suppress(ConnectionResetError):
                assert not peer.recv(1)
    with worker(abstract=True, state=state):
        peer, fresh = connect()
        with peer:
            assert fresh["worker"] != grant["worker"]
            send(peer, {**grant, "source": speech()})
            assert not peer.recv(1)
        peer, grant = connect()
        with peer:
            send(peer, {**grant, "deadline_ms": 1, "source": speech()})
            assert not peer.recv(1)
        submit_file(wave_file())
        require_speech_refusal(speech())
        print("PASS worker loss, fresh grant, stale and expired rejection")
    assert not (state / "speech-cache").exists()
    for directory in (None, Path("relative")):
        with worker(state=directory):
            require_speech_refusal(speech(True))
            submit_file(wave_file())
        assert not Path("relative").exists()
        assert not Path("speech-cache").exists()
    print("PASS no general cache writer with missing or relative state directory")


def main():
    if len(sys.argv) == 2:
        check = run
    elif len(sys.argv) == 3 and sys.argv[2] == "--package-smoke":
        # This uses one sealed upload. Only the independent ordinary stream
        # tests establish support for the additive File adapter operation.
        check = general_boundary
    else:
        raise SystemExit("usage: worker.py BINARY [--package-smoke]")
    sys.argv[1] = str(Path(sys.argv[1]).resolve())
    with tempfile.TemporaryDirectory() as temp, contextlib.chdir(temp):
        state = Path("state").resolve()
        state.mkdir(mode=0o700)
        check(state)


if __name__ == "__main__":
    main()
