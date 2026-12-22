"""Synthetic Cargo logs and file names only. No profiler or binary is invoked."""

import shlex
import tempfile
import unittest
from pathlib import Path

from check_speech_export import verify


class SpeechExportTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.cwd = Path(temp.name).resolve()
        self.target = self.cwd / "build output" / "llvm-cov-target"
        self.target.mkdir(parents=True)
        self.template = self.target / "worker-%p-%4m.profraw"
        self.listing = self.target / "worker-profraw-list"
        self.profile = self.target / "worker.profdata"
        self.objects = [
            self.target.relative_to(self.cwd) / "debug/examples/checked_speech",
            self.target / "debug/rpt-advanced-speech",
            self.target / "debug/examples/checked_speech-deadbeef",
            self.target / "debug/deps/rpt_advanced_speech-123abc",
            self.target / "debug/rpt-advanced-media",
        ]
        self.raw = [
            self.target / f"worker-checked-{part}.profraw"
            for part in (
                "amy-client-1",
                "amy-client-2",
                "amy-companion-1",
                "amy-companion-2",
                "absent-client-1",
                "absent-companion-1",
                "memory-client-1",
                "memory-companion-2",
            )
        ]
        self.raw.append(self.target / "worker-4321-987_3.profraw")
        for path in self.raw:
            path.touch()

    def log(self):
        merge = ["llvm-profdata", "merge", "-sparse"]
        merge.extend(["-f", self.listing, "-o", self.profile])
        export = ["llvm-cov", "export", f"-instr-profile={self.profile}"]
        for path in self.objects:
            export.extend(["-object", path])
        return "".join(
            f"Running `{shlex.join(map(str, command))}`\n"
            for command in (merge, export)
        )

    def check(self, log=None):
        data = "".join(f"{path}\n" for path in reversed(self.raw))
        self.listing.write_text(data, encoding="utf-8")
        verify(self.log() if log is None else log, self.target, self.template, self.cwd)

    def test_all_profiles_and_objects_preserved_with_pool_or_plain_template(self):
        for template in ("worker-%p-%4m.profraw", "worker-%p-%m.profraw"):
            with self.subTest(template=template):
                self.template = self.target / template
                self.check()
                self.assertEqual(set(self.raw), set(self.target.glob("*.profraw")))
                expected = [str(path) for path in reversed(self.raw)]
                self.assertEqual(self.listing.read_text().splitlines(), expected)

    def test_hashed_harness_or_same_basename_outside_target_is_insufficient(self):
        for index in (0, 1):
            original = self.objects[index]
            self.objects[index] = self.cwd / "elsewhere" / original.name
            with (
                self.subTest(index=index),
                self.assertRaisesRegex(ValueError, "object"),
            ):
                self.check()
            self.objects[index] = original

    def test_missing_checked_profile_even_when_removed_from_both_places(self):
        self.raw.pop(0).unlink()
        with self.assertRaisesRegex(ValueError, "checked speech"):
            self.check()

    def test_killed_companion_never_supplies_a_profile(self):
        self.raw.append(self.target / "worker-checked-memory-companion-1.profraw")
        self.raw[-1].touch()
        with self.assertRaisesRegex(ValueError, "checked speech"):
            self.check()

    def test_omitted_checked_or_ordinary_profile(self):
        for index in (0, len(self.raw) - 1):
            path = self.raw.pop(index)
            with self.subTest(path=path), self.assertRaises(ValueError):
                self.check()
            self.raw.insert(index, path)

    def test_duplicate_profile(self):
        self.raw.append(self.raw[0])
        with self.assertRaisesRegex(ValueError, "profile list"):
            self.check()

    def test_merge_and_export_must_use_the_same_worker_inputs(self):
        for old in ("worker-profraw-list", "worker.profdata"):
            with self.subTest(old=old), self.assertRaises(ValueError):
                self.check(self.log().replace(old, "other", 1))
        with self.assertRaisesRegex(ValueError, "export profile"):
            self.check(self.log().replace("-instr-profile=", "-instr-profile=other/"))


if __name__ == "__main__":
    unittest.main()
