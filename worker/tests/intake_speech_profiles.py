"""Import one sealed PID1 return before the worker's single coverage export."""

import hashlib
import os
import re
import stat
import subprocess
import sys
from contextlib import contextmanager
from pathlib import Path

NIGHTLY = "nightly-2025-06-24"
HOST = "x86_64-unknown-linux-gnu"
ROOT = f"/opt/rustup/toolchains/{NIGHTLY}-{HOST}"
PROFDATA = f"{ROOT}/lib/rustlib/{HOST}/bin/llvm-profdata"
CASES = {"amy": (2, 2), "absent": (1, 1), "memory": (1, 2)}
OBJECTS = {
    "client": "debug/examples/checked_speech",
    "companion": "debug/rpt-advanced-speech",
}
BUILD_ID = r"(?:[0-9a-f][0-9a-f]){8,64}"
MIB = 1024 * 1024


def need(ok, label):
    if not ok:
        raise ValueError(label)


def directory(path):
    need(path.is_absolute() and path != Path("/"), "absolute directory required")
    need(path.resolve(strict=True) == path and path.is_dir(), "aliased directory")
    return path


@contextmanager
def opened(path, limit, *, binary=False):
    directory(path.parent)
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as stream:
        info = os.fstat(fd)
        need(stat.S_ISREG(info.st_mode) and 0 < info.st_size <= limit, "file bounds")
        need(binary or info.st_nlink == 1, "aliased return")
        yield stream


def report(tool, fd):
    result = subprocess.run(
        [*tool, f"/proc/self/fd/{fd}"],
        pass_fds=(fd,),
        env={"LC_ALL": "C"},
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        check=True,
        timeout=30,
    )
    need(not result.stderr, "tool diagnostics")
    return result.stdout


def profile_id(output):
    lines = [s.strip() for s in output.splitlines() if s.strip()]
    need(lines.count("Binary IDs:") == 1, "missing binary ID section")
    ids = lines[lines.index("Binary IDs:") + 1 :]
    need(len(ids) == 1 and re.fullmatch(BUILD_ID, ids[0]), "profile IDs")
    return ids[0]


def object_identity(path):
    with opened(path, 512 * MIB, binary=True) as f:
        digest = hashlib.file_digest(f, "sha256").hexdigest()
        f.seek(0)
        text = report(["/usr/bin/readelf", "-n"], f.fileno())
    ids = re.findall(rf"Build ID: ({BUILD_ID})\s*$", text, re.MULTILINE)
    need(len(ids) == 1, "executable build ID")
    return digest, ids[0]


def contents(path, limit=16384):
    with opened(path, limit) as f:
        payload = f.read(limit + 1)
    need(0 < len(payload) <= limit, "input size")
    return payload


def digest(payload):
    return hashlib.sha256(payload).hexdigest()


def check_run(data, expected):
    need(data.endswith(b"\n") and b"\r" not in data, "run file terminators")
    need(digest(data) == expected, "stale run")
    rows = data.decode("ascii").splitlines()
    nonces, trees = set(), set()
    for name, row in zip(CASES, rows, strict=True):
        case, nonce, tree, inputs, nightly = row.split("\t")
        need(case == name and nightly == NIGHTLY, "case or toolchain")
        need(re.fullmatch("[0-9a-f]{32}", nonce) and int(nonce, 16), "nonce")
        need(re.fullmatch("[0-9a-f]{40}", tree), "tree")
        need(re.fullmatch("[0-9a-f]{64}", inputs), "sealed inputs")
        trees.add(tree)
        nonces.add(nonce)
    need(len(nonces) == len(CASES) and len(trees) == 1, "mixed run")


def expected(case, data, objects):
    need(data.endswith(b"\n") and b"\r" not in data, "receipt terminators")
    pending = {
        (role, str(i))
        for role, count in zip(OBJECTS, CASES[case], strict=True)
        for i in range(1, count + 1)
    }
    clean, invocations, pids = {}, set(), set()
    for row in data.decode("ascii").splitlines():
        name, role, ordinal, pid, invocation, status, sha = row.split("\t")
        key = role, ordinal
        need(name == case and key in pending, "role or ordinal")
        pending.remove(key)
        need(re.fullmatch("[1-9][0-9]{0,8}", pid) and int(pid) > 1, "PID")
        need(re.fullmatch("[0-9a-f]{32}", invocation) and int(invocation, 16), "unit")
        need(pid not in pids and invocation not in invocations, "duplicate process")
        pids.add(pid)
        invocations.add(invocation)
        need(sha == objects[role][0], "different executable")
        killed = case == "memory" and key == ("companion", "1")
        need(status == ("killed" if killed else "clean"), "termination")
        if not killed:
            clean[role, pid] = ordinal
    need(not pending, "missing process")
    return clean


def admit(inbox, seal, run_pin):
    need(os.environ["RUSTUP_TOOLCHAIN"] == NIGHTLY, "toolchain")
    target = directory(Path(os.environ["CARGO_LLVM_COV_TARGET_DIR"]))
    need(target.name == "llvm-cov-target", "unexpected target name")
    template = Path(os.environ["LLVM_PROFILE_FILE"])
    need(Path(os.environ["CARGO_TARGET_DIR"]) == target, "mixed targets")
    need(template.parent == target, "profile outside active target")
    pattern = r"([a-zA-Z0-9_.-]*)(?:%(?:p|[0-9]*m)[_.-]*)+\.profraw"
    match = re.fullmatch(pattern, template.name)
    need(match, "unexpected cargo profile template")
    prefix = match[1] + "checked-"
    need(not any(p.name.startswith(prefix) for p in target.iterdir()), "reimport")
    directory(inbox)
    need(set(os.listdir(inbox)) == {*CASES, "run.tsv", "SHA256SUMS"}, "return layout")
    manifest = contents(inbox / "SHA256SUMS")
    need(digest(manifest) == seal, "untrusted return")
    run = contents(inbox / "run.tsv")
    check_run(run, run_pin)
    recorded = {"run.tsv": digest(run)}
    objects = {role: object_identity(target / leaf) for role, leaf in OBJECTS.items()}
    need(len({value[1] for value in objects.values()}) == 2, "ambiguous object")
    profiles = {}
    for case in CASES:
        folder = directory(inbox / case)
        receipts = contents(folder / "receipts.tsv")
        recorded[f"{case}/receipts.tsv"] = digest(receipts)
        clean = expected(case, receipts, objects)
        for entry in folder.iterdir():
            if entry.name == "receipts.tsv":
                continue
            raw = re.fullmatch(
                rf"{case}-(client|companion)-([0-9]+)-[0-9]+_0\.profraw", entry.name
            )
            need(raw and raw.groups() in clean, "unexpected profile")
            role = raw[1]
            ordinal = clean.pop(raw.groups())
            payload = contents(entry, 32 * MIB)
            recorded[f"{case}/{entry.name}"] = digest(payload)
            name = f"{prefix}{case}-{role}-{ordinal}.profraw"
            profiles[name] = payload, objects[role][1]
        need(not clean, "missing clean profile")
    lines = "".join(f"{recorded[name]}  {name}\n" for name in sorted(recorded))
    need(lines.encode("ascii") == manifest, "transfer mismatch")

    # Let the pinned tool examine exactly the bytes subsequently imported.
    for payload, build_id in profiles.values():
        with os.fdopen(os.memfd_create("checked-profile"), "w+b") as f:
            f.write(payload)
            f.seek(0)
            text = report([PROFDATA, "show", "--binary-ids"], f.fileno())
            need(profile_id(text) == build_id, "profile from wrong object")

    # Private, quiescent build directory. Never append or overwrite a profile.
    created = []
    try:
        for name, (payload, _) in profiles.items():
            path = target / name
            with path.open("xb") as f:
                created.append(path)
                f.write(payload)
    except BaseException:
        for path in created:
            path.unlink()
        raise


if __name__ == "__main__":
    _, source, return_digest, attempt_digest = sys.argv
    admit(Path(source), return_digest, attempt_digest)
