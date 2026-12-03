"""Benchmark incremental changes to an Oxel program with generated C# dependencies."""

import argparse
from pathlib import Path
import os
import shutil
import statistics
import subprocess
from tempfile import TemporaryDirectory
from time import perf_counter

ROOT = Path(__file__).resolve().parents[1]
EXAMPLE = ROOT / "examples/schema_interop"


def run(root, cli, env, expected):
    start = perf_counter()
    command = [cli, "run", "--manifest-path", "oxel.toml"]
    result = subprocess.run(command, cwd=root, env=env, text=True, capture_output=True)
    duration = (perf_counter() - start) * 1000
    if result.returncode != 0:
        raise RuntimeError(result.stderr or result.stdout)
    if result.stdout.splitlines() != [str(value) for value in expected]:
        raise RuntimeError(f"Expected {expected}, got {result.stdout!r}")
    return duration


def write_edit(path, old, new):
    source = path.read_text(encoding="utf-8")
    if source.count(old) != 1:
        raise RuntimeError(f"Expected one occurrence of {old!r} in {path}")
    path.write_text(source.replace(old, new), encoding="utf-8")


def generation_times(root):
    outputs = [
        root / "schemas/obj/Release/net10.0/schemas/Reading.cs",
        root / "schemas/obj/Release/net10.0/schemas/Wire/Flat/Reading.cs",
    ]
    return tuple(output.stat().st_mtime_ns for output in outputs)


def benchmark(cli, samples, env, uncached):
    times = {case: [] for case in ("first run", "unchanged", "Oxel edit", "schema edit", "C# dependency edit")}
    for _ in range(samples):
        with TemporaryDirectory(prefix="oxel-schema-") as tmp:
            root = Path(tmp)
            shutil.copytree(EXAMPLE, root, dirs_exist_ok=True, ignore=shutil.ignore_patterns("target", "bin", "obj"))
            if uncached:
                manifest = root / "oxel.toml"
                manifest.write_text(manifest.read_text(encoding="utf-8").split("[package.project_cache]")[0], encoding="utf-8")
            times["first run"].append(run(root, cli, env, (30, 1, 30, 100)))
            generated = generation_times(root)
            times["unchanged"].append(run(root, cli, env, (30, 1, 30, 100)))
            write_edit(root / "main.oxel", "+ 0", "+ 1")
            times["Oxel edit"].append(run(root, cli, env, (31, 1, 31, 100)))
            if generation_times(root) != generated:
                raise RuntimeError("An Oxel edit unexpectedly regenerated the C# types")

            write_edit(root / "schemas/reading.proto", "value = 1", "value = 2")
            write_edit(root / "schemas/reading.fbs", "= 100", "= 101")
            times["schema edit"].append(run(root, cli, env, (31, 2, 31, 101)))
            regenerated = generation_times(root)
            if not all(after > before for before, after in zip(generated, regenerated)):
                raise RuntimeError("A schema edit did not regenerate the C# types")

            write_edit(root / "defaults/Defaults.cs", "=> 30", "=> 40")
            times["C# dependency edit"].append(run(root, cli, env, (41, 2, 41, 101)))
            if generation_times(root) != regenerated:
                raise RuntimeError("A C# dependency edit unexpectedly regenerated the C# types")
    return times


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--oxel", type=Path, default=ROOT / "target/release/oxel")
    parser.add_argument("--samples", type=int, default=3)
    parser.add_argument("--uncached", action="store_true", help="use the ordinary SDK build path")
    args = parser.parse_args()
    if args.samples <= 0:
        parser.error("--samples must be positive")
    env = os.environ.copy()
    for variable, tool, version in [
        ("ProtocExe", "protoc", "libprotoc 36.2"),
        ("FlatcExe", "flatc", "flatc version 25.2.10"),
    ]:
        path = env.get(variable) or shutil.which(tool)
        if not path:
            parser.error(f"{tool} is required")
        reported = subprocess.check_output([path, "--version"], text=True).strip()
        if reported != version:
            parser.error(f"Expected {version}, got {reported}")
        env[variable] = path
    times = benchmark(args.oxel.resolve(), args.samples, env, args.uncached)
    for case, values in times.items():
        print(f"{case:<20} {statistics.median(values):7.1f} ms  [{min(values):.1f}, {max(values):.1f}]")


if __name__ == "__main__":
    main()
