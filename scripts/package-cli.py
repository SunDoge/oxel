"""Build and smoke-test an Oxel release archive for the native Rust host."""

import argparse
import hashlib
import json
import os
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


def output(*command, cwd=ROOT, env=None):
    return subprocess.check_output(command, cwd=cwd, env=env, text=True).strip()


def package(output_dir):
    host = next(line[6:] for line in output("rustc", "-vV").splitlines() if line.startswith("host: "))
    if host not in TARGETS:
        raise SystemExit(f"Unsupported release host: {host}")
    windows = host.endswith("-windows-msvc")
    executable = "oxel.exe" if windows else "oxel"
    metadata = json.loads(output("cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"))
    version = next(pkg["version"] for pkg in metadata["packages"] if pkg["name"] == "oxel-cli")
    subprocess.run(
        ["cargo", "build", "--release", "--locked", "-p", "oxel-cli", "--target", host],
        cwd=ROOT, check=True,
    )

    target_dir = Path(metadata["target_directory"])
    name = f"oxel-{version}-{host}"
    with tempfile.TemporaryDirectory() as temporary:
        work = Path(temporary)
        stage = work / name
        stage.mkdir()
        shutil.copy2(target_dir / host / "release" / executable, stage)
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

        output_dir.mkdir(parents=True, exist_ok=True)
        destination = Path(shutil.copy2(archive, output_dir))
    with destination.open("rb") as file:
        digest = hashlib.file_digest(file, "sha256").hexdigest()
    (output_dir / "SHA256SUMS").write_bytes(f"{digest}  {destination.name}\n".encode("ascii"))
    if github_output := os.getenv("GITHUB_OUTPUT"):
        with open(github_output, "a", encoding="utf-8") as file:
            file.write(f"bundle={destination.name}\n")
    print(destination)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output_dir", nargs="?", type=Path, default=Path("target/preview"))
    package(parser.parse_args().output_dir.resolve())
