use std::{path::Path, process::Command};

#[test]
#[ignore = "requires System.CommandLine from NuGet"]
fn training_cli_parses_typed_arguments_and_propagates_exit_codes() {
    for name in ["argparse", "argparse_derive"] {
        check_example(name);
    }
}

fn check_example(name: &str) {
    let project = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .join(name);
    let build = Command::new(env!("CARGO_BIN_EXE_oxel"))
        .current_dir(&project)
        .args(["compile", "--locked"])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let assembly = project.join(String::from_utf8(build.stdout).unwrap().trim());
    let cases: &[(&[&str], i32, &str)] = &[
        (&["llama"], 0, "model=llama rank=4 checkpoint=False"),
        (
            &["--rank", "8", "llama", "--checkpoint"],
            0,
            "model=llama rank=8 checkpoint=True",
        ),
        (&["--help"], 0, "LoRA rank"),
        (&[], 1, "model"),
        (&["llama", "--rank", "bad"], 1, "--rank"),
        (&["llama", "--unknown"], 1, "--unknown"),
        (&["llama", "--rank", "0"], 2, "Rank must be positive."),
    ];
    for &(args, code, expected) in cases {
        let output = Command::new("dotnet")
            .arg(&assembly)
            .args(args)
            .output()
            .unwrap();
        let message = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.status.code(), Some(code), "{args:?}: {message}");
        assert!(message.contains(expected), "{args:?}: {message}");
    }
}

#[test]
fn rejects_invalid_derive_schema_before_clr_resolution() {
    for schema in [
        "#[arg(positional, positional)] x: string",
        "#[arg(default = 4)] help: i32",
        "missing_default: i32",
        "#[arg(positional)] misplaced: bool",
    ] {
        let source = format!("#[derive(CliArgs)] struct Args {{ {schema} }} fn main() {{}}");
        assert!(
            oxel::check(&source)
                .unwrap_err()
                .iter()
                .any(|e| e.code == "E0346")
        );
    }
}

#[test]
#[ignore = "requires System.CommandLine from NuGet"]
fn derived_option_still_evaluates_computed_defaults() {
    let project = tempfile::tempdir().unwrap();
    let dir = project.path();
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/argparse_derive");
    for file in ["main.oxel", "oxel.toml.nuget.net10.0.lock.json"] {
        std::fs::copy(examples.join(file), dir.join(file)).unwrap();
    }
    std::fs::write(
        dir.join("oxel.toml"),
        include_str!("../../../examples/argparse_derive/oxel.toml")
            .replace("../../stdlib/cli/args.oxel", "args.oxel"),
    )
    .unwrap();
    std::fs::write(
        dir.join("args.oxel"),
        include_str!("../../../stdlib/cli/args.oxel"),
    )
    .unwrap();
    let schema = include_str!("../../../examples/argparse_derive/schema.oxel")
        .replace("default = 4", "default = rank_for(3)");
    std::fs::write(
        dir.join("schema.oxel"),
        format!("{schema}\ncomptime fn rank_for(n: i32) -> i32 {{ 1 << n }}"),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_oxel"))
        .current_dir(dir)
        .args(["run", "--locked", "--", "llama"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "model=llama rank=8 checkpoint=False"
    );
}
