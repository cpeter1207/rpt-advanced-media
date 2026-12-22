"""Check the worker's saved verbose export and merge inventory without rerunning LLVM."""

import os
import re
import shlex
import sys
from collections import Counter
from pathlib import Path

from export_rust_coverage import object_commands
from intake_speech_profiles import CASES, NIGHTLY, OBJECTS, contents, directory, need


def verify(log, target, template, cwd):
    """Run after export, before removing anything from the quiescent target."""
    directory(target)
    need(target.name == "llvm-cov-target", "unexpected worker target")
    need(template.parent == target, "mixed profile targets")
    need(
        re.fullmatch(r"worker-%p-%[0-9]*m\.profraw", template.name), "profile template"
    )
    listing = target / "worker-profraw-list"
    profile = target / "worker.profdata"

    # cargo-llvm-cov 0.6.21 records absolute profile paths and may log relative objects.
    commands = object_commands(log)
    objects = Counter(cwd / args[-1] for args in commands)
    for role, leaf in OBJECTS.items():
        need(objects[target / leaf] == 1, f"expected one exact {role} object")
    for args in commands:
        need(f"-instr-profile={profile}" in args, "different export profile")

    merges = []
    for line in re.findall(r"Running `(.*)`", log):
        args = shlex.split(line)
        if args[1:2] == ["merge"] and Path(args[0]).name == "llvm-profdata":
            merges.append(args[2:])
    expected_merge = ["-sparse", "-f", str(listing), "-o", str(profile)]
    need(merges == [expected_merge], "merge inputs")

    # Compare the entire list, including all ordinary Rust and protocol profiles.
    raw = contents(listing, 4 * 1024 * 1024)
    need(raw.endswith(b"\n") and b"\r" not in raw, "profile list terminators")
    listed = Counter(raw[:-1].decode("utf-8").split("\n"))
    inventory = Counter(str(p) for p in target.glob("*.profraw"))
    need(listed == inventory, "incomplete or duplicated Cargo profile list")

    prefix = template.name.partition("%")[0] + "checked-"
    expected = {
        str(target / f"{prefix}{case}-{role}-{i}.profraw")
        for case, counts in CASES.items()
        for role, count in zip(OBJECTS, counts, strict=True)
        for i in range(1, count + 1)
        if (case, role, i) != ("memory", "companion", 1)
    }
    checked = {p for p in listed if Path(p).name.startswith(prefix)}
    need(len(expected) == 8 and checked == expected, "checked speech profiles")


if __name__ == "__main__":
    _, command_log = sys.argv
    need(os.environ["RUSTUP_TOOLCHAIN"] == NIGHTLY, "toolchain")
    target_dir = Path(os.environ["CARGO_LLVM_COV_TARGET_DIR"])
    need(Path(os.environ["CARGO_TARGET_DIR"]) == target_dir, "mixed targets")
    verify(
        Path(command_log).read_text(encoding="utf-8"),
        target_dir,
        Path(os.environ["LLVM_PROFILE_FILE"]),
        Path.cwd(),
    )
