"""Build and smoke-test an Oxel release archive for the native Rust host or six cross targets."""

import argparse
import hashlib
import json
import os
import re
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
TARGETS = {
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "x86_64-apple-darwin",
    "aarch64-apple-darwin",
    "x86_64-pc-windows-msvc",
    "aarch64-pc-windows-msvc",
}

CROSS_TARGETS = {
    "x86_64-unknown-linux-gnu": "x86_64-unknown-linux-gnu.2.28",
    "aarch64-unknown-linux-gnu": "aarch64-unknown-linux-gnu.2.28",
    "x86_64-apple-darwin": "x86_64-apple-darwin",
    "aarch64-apple-darwin": "aarch64-apple-darwin",
    "x86_64-pc-windows-gnullvm": "x86_64-pc-windows-gnullvm",
    "aarch64-pc-windows-gnullvm": "aarch64-pc-windows-gnullvm",
}

CROSS_BINARY_FORMATS = {
    "x86_64-unknown-linux-gnu": ("ELF 64-bit", "x86-64"),
    "aarch64-unknown-linux-gnu": ("ELF 64-bit", "ARM aarch64"),
    "x86_64-apple-darwin": ("Mach-O 64-bit", "x86_64"),
    "aarch64-apple-darwin": ("Mach-O 64-bit", "arm64"),
    "x86_64-pc-windows-gnullvm": ("PE32+", "x86-64"),
    "aarch64-pc-windows-gnullvm": ("PE32+", "Aarch64"),
}


def output(*command, cwd=ROOT, env=None):
    return subprocess.check_output(command, cwd=cwd, env=env, text=True).strip()


def package(output_dir, cross):
    host = next(line[6:] for line in output("rustc", "-vV").splitlines() if line.startswith("host: "))
    if cross and host != "x86_64-unknown-linux-gnu":
        raise SystemExit(f"Cross packaging requires an x86-64 Linux host. Found {host}.")
    if host not in TARGETS:
        raise SystemExit(f"Unsupported release host: {host}")
    metadata = json.loads(output("cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"))
    version = next(pkg["version"] for pkg in metadata["packages"] if pkg["name"] == "oxel-cli")
    targets = CROSS_TARGETS if cross else {host: host}
    command = ["cargo", "zigbuild" if cross else "build", "--release", "--locked", "-p", "oxel-cli"]
    for target in targets.values():
        command.extend(("--target", target))
    subprocess.run(command, cwd=ROOT, check=True)

    output_dir.mkdir(parents=True, exist_ok=True)
    target_dir = Path(metadata["target_directory"])
    archives = [
        archive_cli(output_dir, target_dir, target, version, host, cross)
        for target in targets
    ]
    checksums = []
    for archive in archives:
        with archive.open("rb") as file:
            digest = hashlib.file_digest(file, "sha256").hexdigest()
        checksums.append(f"{digest}  {archive.name}\n")
    (output_dir / "SHA256SUMS").write_bytes("".join(checksums).encode("ascii"))
    for archive in archives:
        print(archive)


def archive_cli(output_dir, target_dir, target, version, host, cross):
    windows = "-windows-" in target
    executable = "oxel.exe" if windows else "oxel"
    name = f"oxel-{version}-{target}"
    with tempfile.TemporaryDirectory() as temporary:
        work = Path(temporary)
        stage = work / name
        stage.mkdir()
        shutil.copy2(target_dir / target / "release" / executable, stage)
        for name_to_copy in ("LICENSE", "README.md", "CHANGELOG.md"):
            shutil.copy2(ROOT / name_to_copy, stage)
        for directory in ("docs", "stdlib"):
            shutil.copytree(ROOT / directory, stage / directory)

        archive = Path(shutil.make_archive(
            str(stage), "zip" if windows else "gztar", root_dir=work, base_dir=name,
        ))
        extracted = work / "extracted"
        shutil.unpack_archive(archive, extracted)
        cli = extracted / name / executable
        if cross:
            description = output("file", "-b", cli)
            # Different versions of file(1) use ARM64 or Aarch64 for PE binaries.
            normalized = re.sub(r"\bARM64\b", "Aarch64", description)
            if not all(part.casefold() in normalized.casefold() for part in CROSS_BINARY_FORMATS[target]):
                raise SystemExit(f"Unexpected binary format for {target}: {description}")
        if target == host:
            smoke_test(cli, work, version)
        return Path(shutil.copy2(archive, output_dir))


def smoke_test(cli, work, version):
    smoke = work / "smoke"
    smoke.mkdir()
    for example in ("hello.oxel", "unit_tests.oxel"):
        # Git on Windows may check fixtures out with CRLF; fmt expects LF.
        source = (ROOT / "examples" / example).read_text(encoding="utf-8")
        (smoke / example).write_text(source, encoding="utf-8", newline="\n")

    actual_version = output(cli, "--version", cwd=smoke)
    if actual_version != f"oxel {version}":
        raise SystemExit(f"Unexpected CLI version: {actual_version}")
    output(cli, "check", "hello.oxel", cwd=smoke, env={**os.environ, "PATH": ""})
    output(cli, "fmt", "--check", "hello.oxel", cwd=smoke)
    actual_result = output(cli, "run", "hello.oxel", cwd=smoke)
    if actual_result != "30":
        raise SystemExit(f"Unexpected hello output: {actual_result}")
    output(cli, "test", "unit_tests.oxel", cwd=smoke)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output_dir", nargs="?", type=Path, default=Path("target/preview"))
    parser.add_argument("--cross", action="store_true", help="build all release targets with cargo zigbuild")
    args = parser.parse_args()
    package(args.output_dir.resolve(), args.cross)
