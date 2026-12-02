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
