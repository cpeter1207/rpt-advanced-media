"""Synthetic sealed return folders. No LLVM or guest process is executed."""

import hashlib
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import intake_speech_profiles as intake


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


class IntakeTests(unittest.TestCase):
    def setUp(self):
        local = tempfile.TemporaryDirectory()
        self.addCleanup(local.cleanup)
        root = Path(local.name)
        self.dest = root / "llvm-cov-target"
        self.inbox = root / "return"
        self.inbox.mkdir()
        self.env = {
            "CARGO_LLVM_COV_TARGET_DIR": str(self.dest),
            "CARGO_TARGET_DIR": str(self.dest),
            "LLVM_PROFILE_FILE": str(self.dest / "worker-%p-%m.profraw"),
            "RUSTUP_TOOLCHAIN": "nightly-2025-06-24",
        }
        self.client = self.dest / "debug/examples/checked_speech"
        self.client.parent.mkdir(parents=True)
        self.client.write_bytes(b"client")
        self.speech = self.dest / "debug/rpt-advanced-speech"
        self.speech.write_bytes(b"companion")
        identities = []
        for seq, case in enumerate(("amy", "absent", "memory"), 1):
            folder = self.inbox / case
            folder.mkdir()
            identities.append(
                f"{case}\t{seq:032x}\t{'a' * 40}\t{'b' * 64}\tnightly-2025-06-24\n"
            )
            rows = []
            pid = 22
            for role, exe in (("client", self.client), ("companion", self.speech)):
                twice = case == "amy" or (case == "memory" and role == "companion")
                for ordinal in range(1, 3 if twice else 2):
                    pid += 1
                    killed = case == "memory" and role == "companion" and ordinal == 1
                    result = "killed" if killed else "clean"
                    rows.append(
                        f"{case}\t{role}\t{ordinal}\t{pid}\t{pid:032x}\t"
                        f"{result}\t{sha(exe)}\n"
                    )
                    if not killed:
                        path = folder / f"{case}-{role}-{pid}-987_0.profraw"
                        path.write_bytes(exe.read_bytes() + path.name.encode())
            (folder / "receipts.tsv").write_text("".join(rows))
        run = self.inbox / "run.tsv"
        run.write_text("".join(identities))
        self.pin = sha(run)
        self.raw = self.inbox / "amy/amy-client-23-987_0.profraw"
        self.source = self.inbox / "amy/receipts.tsv"
        self.seal()

    def seal(self):
        paths = [self.inbox / "run.tsv", *self.inbox.glob("*/*")]
        sealed = self.inbox / "SHA256SUMS"
        sealed.write_text(
            "".join(f"{sha(p)}  {p.relative_to(self.inbox)}\n" for p in sorted(paths))
        )
        self.digest = sha(sealed)

    def admit(self):
        # Detector is mocked at the tool boundary. Real descriptors still travel
        # through the same open, pin, name, size, and digest checks.
        def report(tool, fd):
            client = os.pread(fd, 6, 0) == b"client"
            value = ("c" if client else "d") * 40
            if "show" in tool:
                return f"Binary IDs:\n{value}\n"
            return f"Build ID: {value}\n"

        with (
            patch.dict(os.environ, self.env, clear=True),
            patch.object(intake, "report", side_effect=report),
        ):
            intake.admit(self.inbox, self.digest, self.pin)

    def refused(self):
        with self.assertRaises((ValueError, OSError)):
            self.admit()
        self.assertFalse(list(self.dest.glob("*.profraw")))

    def test_only_clean_siblings_keep_cargo_prefix_and_bytes(self):
        self.admit()
        files = list(self.dest.glob("worker-checked-*.profraw"))
        self.assertEqual(len(files), 8)
        expected = sorted(p.read_bytes() for p in self.inbox.glob("*/*.profraw"))
        self.assertEqual(sorted(p.read_bytes() for p in files), expected)
        with self.assertRaises((ValueError, OSError)):
            self.admit()
        self.assertEqual(sorted(p.read_bytes() for p in files), expected)

    def test_wrong_binary_id_even_with_updated_input_hash(self):
        self.raw.write_bytes(self.speech.read_bytes())
        self.seal()
        self.refused()

    def test_no_missing_or_multiple_ids(self):
        for text in ("", "Binary IDs:\n", "Binary IDs:\n" + ("a" * 40 + "\n") * 2):
            with self.assertRaises(ValueError):
                intake.profile_id(text)

    def test_wrong_original_binary(self):
        self.speech.write_bytes(b"recompiled")
        self.refused()

    def test_wrong_attempt_even_with_fresh_return_seal(self):
        run = self.inbox / "run.tsv"
        run.write_text(run.read_text().replace("a" * 40, "e" * 40))
        self.seal()
        self.refused()

    def test_unsealed_mutation(self):
        self.raw.write_bytes(b"client altered")
        self.refused()

    def test_duplicate_pid(self):
        self.source.write_text(self.source.read_text().replace("\t24\t", "\t23\t"))
        self.seal()
        self.refused()

    def test_no_profile_for_interrupted_companion(self):
        extra = self.inbox / "memory/memory-companion-24-987_0.profraw"
        extra.write_bytes(b"companion")
        self.seal()
        self.refused()

    def test_missing_raw(self):
        self.raw.unlink()
        self.seal()
        self.refused()

    def test_alias_rejected(self):
        other = self.inbox.parent / "elsewhere"
        self.raw.rename(other)
        self.raw.symlink_to(other)
        self.refused()

    def test_wrong_profile_directory(self):
        self.env["LLVM_PROFILE_FILE"] = str(self.dest.parent / "worker-%p-%m.profraw")
        self.refused()

    def test_extra_module_rejected_even_if_first_is_missing(self):
        self.raw.rename(self.raw.with_name("amy-client-23-987_1.profraw"))
        self.seal()
        self.refused()

    def test_failed_service_is_not_clean_coverage(self):
        line = self.source.read_text().replace("\tclean\t", "\tkilled\t")
        self.source.write_text(line)
        self.seal()
        self.refused()

    def test_nonce_reuse(self):
        run = self.inbox / "run.tsv"
        run.write_text(run.read_text().replace(f"{2:032x}", f"{1:032x}"))
        self.pin = sha(run)
        self.seal()
        self.refused()


if __name__ == "__main__":
    unittest.main()
