# Oxel 0.1.0 preview

Oxel is a CLR-targeted language experiment. Development of the 0.1.0 preview includes testing Rust interop with RXLA inference workloads. CLI bundles can be built and verified locally. The compiler targets .NET 10 and uses the .NET SDK for Native AOT publishing.

## Verify and package

From the repository root on Linux, with Rust 1.91 or newer, the .NET 10 SDK, and Python 3.11 or newer:

```sh
cargo fmt --all -- --check
cargo test --workspace --locked
bash scripts/package-cli.sh target/closeout
(cd target/closeout && sha256sum -c SHA256SUMS)
```

The packaging script builds the release CLI, bundles the documentation and standard library sources, and verifies the archive after extraction. It checks the Hello example without .NET on PATH, runs it with .NET, and executes the Oxel unit test example.

## Publishing and platform support

The [release workflow](../.github/workflows/release.yml) opens a release PR on changes to the default branch. Merging a release PR cross-compiles CLI bundles for Linux, macOS and Windows on x86-64 and ARM64 from a Linux runner. A manual workflow run produces Actions artifacts for preview testing.

Plan on building and smoke-testing Native AOT applications on native runners for each supported target. A Linux-to-Windows x64 experiment linked an Oxel program and a Rust static library with the Windows SDK libraries supplied by xwin and `lld-link`. The executable passed its Rust interop assertion under Wine. A Zig-only attempt reached the linker and failed to resolve MSVC runtime symbols required by the official Windows Native AOT libraries.

See the [development guide](development.md) for the compiler architecture and [interop guide](interop.md) for rebuilding the Rust integration examples.
