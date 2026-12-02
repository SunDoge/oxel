"""Compare Oxel/CoreCLR with this Python interpreter. Run after cargo build --release."""
import argparse
from pathlib import Path
import shutil
import statistics
import subprocess
import sys
from tempfile import TemporaryDirectory
from time import perf_counter_ns

ROOT = Path(__file__).resolve().parents[1]
BENCH = ROOT / "crates/oxel-cli/benches"


def sample(command, cwd, timed_inside):
    start = perf_counter_ns()
    output = subprocess.check_output(command, cwd=cwd, text=True)
    wall_ns = perf_counter_ns() - start
    values = list(map(int, output.split()))
    if timed_inside:
        checksum, ticks, frequency = values
        return checksum, 1000 * ticks / frequency
    checksum, = values
    return checksum, wall_ns / 1e6


def compare(title, commands, cwd, samples, timed_inside):
    expected = None
    times = {name: [] for name in commands}
    for index in range(samples + 1):
        names = list(commands)
        offset = index % len(names)
        for name in names[offset:] + names[:offset]:
            checksum, ms = sample(commands[name], cwd, timed_inside)
            if expected is None:
                expected = checksum
            if checksum != expected:
                raise ValueError(f"{title}, {name}: expected {expected}, got {checksum}")
            if index:
                times[name].append(ms)
    for name, values in times.items():
        print(f"{title:10} {name:10} {statistics.median(values):9.3f} ms"
              f"  [{min(values):.3f}, {max(values):.3f}]  checksum={expected}", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--samples", type=int, default=7)
    parser.add_argument("--oxel", type=Path, default=ROOT / "target/release/oxel")
    args = parser.parse_args()
    if args.samples < 1:
        parser.error("--samples must be positive")
    oxel = args.oxel.resolve()
    dotnet = shutil.which("dotnet")
    if not dotnet:
        parser.error("dotnet must be on PATH")
    with TemporaryDirectory() as tmp:
        cwd = Path(tmp)
        for title, source in [
            ("startup", ROOT / "examples/hello.oxel"),
            ("batching", BENCH / "python/batching.oxel"),
            ("kernel", BENCH / "managed/kernel.oxel"),
        ]:
            source = Path(shutil.copy(source, cwd))
            flags = [] if title == "startup" else ["--framework"]
            dll = subprocess.check_output(
                [oxel, "compile", *flags, source], cwd=cwd, text=True
            ).strip()
            if title == "startup":
                py = cwd / "hello.py"
                py.write_text("def add(a, b):\n    return a + b\n\nprint(add(10, 20))\n")
            else:
                py = BENCH / "python" / f"{title}.py"
            commands = {"CPython": [sys.executable, py], "CoreCLR": [dotnet, dll]}
            if title == "startup":
                commands["oxel run"] = [oxel, "run", source]
            compare(title, commands, cwd, args.samples, title != "startup")


if __name__ == "__main__":
    main()
