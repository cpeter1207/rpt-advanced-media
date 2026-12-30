"""Evidence reuse rejects stale source, report, DSO, and other fixture bytes."""

import json
import os
import subprocess
import sys
import tempfile
import unittest
from importlib import import_module
from pathlib import Path

TOOLS = Path(__file__).resolve().parents[1] / "tools"
sys.path.insert(0, str(TOOLS))
coverage_stamp = import_module("coverage_stamp")


def entry(path):
    return {
        "filename": str(path),
        "summary": {
            "lines": {"count": 1, "covered": 1},
            "branches": {"count": 2, "covered": 2},
        },
    }


class CoverageStamp(unittest.TestCase):
    def test_missing_or_incomplete_production_coverage_is_rejected(self):
        with tempfile.TemporaryDirectory() as temp:
            src = Path(temp) / "src"
            (src / "tests").mkdir(parents=True)
            (src / "tests/fixture.rs").touch()
            source = src / "lib.rs"
            source.touch()
            record = entry(source)
            report = {"data": [{"files": [record]}]}
            coverage_stamp.check_coverage(src, report)
            for metric in ("lines", "branches"):
                values = record["summary"][metric]
                values["covered"] -= 1
                with self.assertRaisesRegex(ValueError, metric):
                    coverage_stamp.check_coverage(src, report)
                values["covered"] += 1
            (src / "missing.rs").touch()
            with self.assertRaisesRegex(ValueError, "inventory"):
                coverage_stamp.check_coverage(src, report)

    def test_exact_evidence_and_no_second_test_command(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            for name in coverage_stamp.FILES:
                (root / name).write_bytes(b"fixed")
            (root / "src").mkdir()
            source_file = root / "src/lib.rs"
            source_file.write_bytes(b"source")
            fixtures = root / "fixtures"
            fixtures.mkdir()
            for name in coverage_stamp.FIXTURES:
                (fixtures / name).write_bytes(b"fixture")
            report = root / "rust.json"
            payload = {"data": [{"files": [entry(source_file)]}]}
            report.write_text(json.dumps(payload), encoding="utf-8")
            env = {
                **os.environ,
                "RPTADV_QUALITY_IMAGE": "image@sha256:retained",
            }

            def invoke(mode, *extra, image=None):
                return subprocess.run(
                    [
                        sys.executable,
                        str(TOOLS / "coverage_stamp.py"),
                        mode,
                        "toolchain",
                        str(report),
                        *(str(fixtures / name) for name in coverage_stamp.FIXTURES),
                        *extra,
                    ],
                    cwd=root,
                    env=env
                    if image is None
                    else {**env, "RPTADV_QUALITY_IMAGE": image},
                    capture_output=True,
                    check=False,
                )

            key = invoke("inputs").stdout.decode().strip()
            self.assertTrue(key)
            self.assertNotEqual(invoke("verify").returncode, 0)
            self.assertNotEqual(invoke("record", "different").returncode, 0)
            result = invoke("record", key)
            self.assertEqual(result.returncode, 0, result.stderr)
            result = invoke("verify")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn(b"no test rerun", result.stdout)
            for path in [
                report,
                source_file,
                *(fixtures / name for name in coverage_stamp.FIXTURES),
            ]:
                with self.subTest(path=path):
                    data = path.read_bytes()
                    path.write_bytes(data + b" ")
                    rejected = invoke("verify")
                    self.assertNotEqual(rejected.returncode, 0)
                    self.assertIn(b"make coverage-generate", rejected.stderr)
                    path.write_bytes(data)
            self.assertNotEqual(invoke("verify", image="other").returncode, 0)


if __name__ == "__main__":
    unittest.main()
