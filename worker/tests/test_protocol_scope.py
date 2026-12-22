"""Keep the full worker suite separate from the installed package smoke."""

import sys
import unittest
from pathlib import Path
from unittest.mock import patch

import worker


class ProtocolScope(unittest.TestCase):
    def test_package_runs_one_sealed_boundary_without_the_full_suite(self):
        with (
            patch.object(sys, "argv", ["worker.py", "daemon", "--package-smoke"]),
            patch.object(worker, "run") as full,
            patch.object(worker, "worker") as launch,
            patch.object(worker, "require_speech_refusal") as reject,
            patch.object(worker, "submit_file") as submit,
        ):
            process = launch.return_value.__enter__.return_value
            process.poll.return_value = None
            process.returncode = 0
            worker.main()
        full.assert_not_called()
        launch.assert_called_once()
        reject.assert_any_call(worker.speech())
        submit.assert_called_once_with(worker.wave_file())

    def test_default_is_full_and_unknown_options_fail_closed(self):
        with (
            patch.object(sys, "argv", ["worker.py", "daemon"]),
            patch.object(worker, "run") as full,
            patch.object(worker, "general_boundary") as smoke,
        ):
            worker.main()
            sys.argv.append("--unknown")
            with self.assertRaises(SystemExit):
                worker.main()
        full.assert_called_once()
        smoke.assert_not_called()

    def test_only_the_package_caller_selects_smoke(self):
        tests = Path(__file__).parent
        package = (tests / "package-check.sh").read_text()
        script = (tests / "installed.sh").read_text()
        self.assertEqual(package.count("sh tests/installed.sh"), 1)
        self.assertIn('sh tests/installed.sh "$stage/runtime" --package-smoke', package)
        self.assertEqual(script.count("python3 tests/worker.py"), 1)
        self.assertIn('python3 tests/worker.py "$root/usr/libexec/$name" "$@"', script)
        self.assertNotIn("--package-smoke", (tests.parent / "Makefile").read_text())


if __name__ == "__main__":
    unittest.main()
