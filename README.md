# Oxel

Oxel is a statically typed language for .NET with Rust-inspired syntax. Use NuGet libraries directly and generate native bindings from C headers or Rust C ABI exports with `oxel bindgen`. Its Rust compiler emits CIL for CoreCLR and supports Native AOT publishing through the .NET SDK.

The 0.1.0 preview is being tested with RXLA inference workloads. See [project status](docs/status.md) for the verification and release handoff.

## Install

Install the CLI from [GitHub Releases](https://github.com/SunDoge/oxel/releases)
with [mise](https://mise.jdx.dev/):

```sh
mise use -g github:SunDoge/oxel
oxel --version
```

Install .NET 10 separately to run Oxel programs, or the .NET 10 SDK to compile
against framework references and publish Native AOT apps.

## Quick start

Install Rust 1.91 or later and the .NET 10 SDK. From the repository root, run the example:

```sh
cargo run --locked -- run examples/hello.oxel
```

The example prints `30`. To install the CLI locally, run `cargo install --path crates/oxel-cli --locked`.

```rust
fn add(a: i32, b: i32) -> i32 {
    a + b
}

fn main() {
    let result = add(10, 20);
    println(result);
}
```

## Documentation

- [CLI guide](docs/cli.md) covers checking, compiling, running, formatting, testing, diagnostics, and Native AOT.
- [Everyday Oxel](docs/language.md#everyday-oxel) introduces the usual spellings for bindings, errors, async, and imports. The reference follows on the same page.
- [Projects and NuGet](docs/projects.md) covers modules, manifests, managed libraries, and dependency locking.
- [CLR and native interop](docs/interop.md) covers .NET assemblies, delegates, P/Invoke, and Rust bindings.
- [Application examples](docs/examples.md) covers ONNX Runtime, web servers, desktop apps, and hot reload.
- [Editor setup](docs/editor.md) covers Zed, LSP, and debugging.
- [Compiler development](docs/development.md) covers architecture, tests, benchmarks, and releases.

## License

[Apache License 2.0](LICENSE)
