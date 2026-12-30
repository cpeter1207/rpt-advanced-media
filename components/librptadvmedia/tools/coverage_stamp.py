"""Bind a successful AMD64 coverage report to its source and actual fixture bytes."""

import hashlib
import json
import os
import sys
from pathlib import Path

ROOTS = (".github", "debian", "src", "tests", "tools", "include", "containers")
FILES = (
    "AGENTS.md",
    "QUALITY.md",
    "COPYING",
    "LICENSE",
    ".dockerignore",
    "build.rs",
    "rptadvmedia.pc.in",
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain.toml",
    "README.md",
    "Makefile",
    "Doxyfile",
)
FIXTURES = (
    "file_sdk",
    "file_runtime",
    "speech_sdk",
    "speech_runtime",
    "file_header",
    "file_types",
    "speech_header",
    "speech_types",
    "english",
    "ffmpeg",
    "cc",
)


def sha(path):
    with path.open("rb") as handle:
        return hashlib.file_digest(handle, "sha256").hexdigest()


def digest(payload):
    return hashlib.sha256(json.dumps(payload, sort_keys=True).encode()).hexdigest()


def source(root):
    paths = [root / name for name in FILES]
    for name in (".gitattributes", ".gitignore"):
        if (root / name).is_file():
            paths.append(root / name)
    paths.extend(
        path
        for directory in ROOTS
        for path in (root / directory).rglob("*")
        if path.is_file() and "__pycache__" not in path.parts
    )
    return digest(
        [(path.relative_to(root).as_posix(), sha(path)) for path in sorted(paths)]
    )


def inputs(root, toolchain, fixtures):
    return {
        "source": source(root),
        "toolchain": toolchain,
        "image": os.environ.get("RPTADV_QUALITY_IMAGE", ""),
        "rustflags": os.environ.get("RUSTFLAGS", ""),
        "encoded_rustflags": os.environ.get("CARGO_ENCODED_RUSTFLAGS", ""),
        "fixtures": {
            name: [str(path.resolve(strict=True)), sha(path)]
            for name, path in zip(FIXTURES, fixtures, strict=True)
        },
    }


def check_coverage(root, report):
    """Require each production file and every measured line and branch outcome."""
    expected = {
        path.resolve()
        for path in root.rglob("*.rs")
        if "tests" not in path.relative_to(root).parts
    }
    seen = set()
    totals = {"lines": 0, "branches": 0}
    failures = []
    for datum in report["data"]:
        for entry in datum["files"]:
            path = Path(entry["filename"]).resolve()
            if not path.is_relative_to(root):
                continue
            if "tests" in path.relative_to(root).parts:
                continue
            if path in seen:
                raise ValueError(f"duplicate coverage for {path}")
            seen.add(path)
            for metric in totals:
                values = entry["summary"][metric]
                covered, count = values["covered"], values["count"]
                empty_file = metric == "lines" and not count
                if covered != count or count < 0 or empty_file:
                    failures.append(f"{path}: {metric} {covered}/{count}")
                totals[metric] += count
    if not expected or expected != seen:
        raise ValueError(f"production coverage inventory mismatch: {expected ^ seen}")
    if failures:
        raise ValueError("\n".join(failures))
    if not all(totals.values()):
        raise ValueError("empty production line or branch coverage")
    print(f"verified {len(seen)} production files, {totals}")


def main():
    mode, toolchain, report, *args = sys.argv[1:]
    fixtures = [Path(arg) for arg in args[: len(FIXTURES)]]
    report = Path(report)
    stamp = report.with_name("native-evidence.json")
    try:
        before = inputs(Path.cwd(), toolchain, fixtures)
        key = digest(before)
        if mode == "inputs":
            print(key)
            return
        raw = report.read_bytes()
        check_coverage(Path.cwd() / "src", json.loads(raw))
        actual = {**before, "report": hashlib.sha256(raw).hexdigest()}
        if mode == "record":
            if key != args[len(FIXTURES)]:
                raise ValueError(
                    "source or native inputs changed during the instrumented suite"
                )
            temp = stamp.with_suffix(".tmp")
            temp.write_text(json.dumps(actual, indent=2) + "\n", encoding="utf-8")
            temp.replace(stamp)
        elif mode == "verify":
            if json.loads(stamp.read_text(encoding="utf-8")) != actual:
                raise ValueError(
                    "coverage source, report, or native fixture identity changed"
                )
            print("Verified exact prior instrumented report with no test rerun.")
        else:
            raise ValueError(f"unknown coverage evidence operation: {mode}")
    except (OSError, KeyError, TypeError, ValueError) as error:
        raise SystemExit(
            f"{error}. Run make coverage-generate to regenerate evidence."
        ) from error


if __name__ == "__main__":
    main()
