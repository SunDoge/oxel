use std::{fs, process::Command};
use tempfile::tempdir;

#[test]
#[cfg(target_os = "linux")]
fn c_and_rust_declarations_call_the_same_native_export() {
    let root = tempdir().unwrap();
    let root = root.path();
    fs::write(
        root.join("types.h"),
        "#include <stdint.h>\nint unrelated(void);\n",
    )
    .unwrap();
    fs::write(
        root.join("api.h"),
        "#include \"types.h\"\nint32_t add(int32_t, int32_t);\nint32_t add(int32_t x, int32_t y);",
    )
    .unwrap();
    fs::write(
        root.join("api.rs"),
        "#[unsafe(no_mangle)] pub extern \"C\" fn add(x: i32, y: i32) -> i32 { x+y }",
    )
    .unwrap();
    let lib = root.join("libprobe.so");
    assert!(
        Command::new("rustc")
            .current_dir(root)
            .args(["--edition=2024", "--crate-type=cdylib", "api.rs", "-o"])
            .arg(&lib)
            .status()
            .unwrap()
            .success()
    );
    fs::write(
        root.join("main.oxel"),
        "fn main() { System.Console.WriteLine(add(10, 20)); }",
    )
    .unwrap();
    for input in ["api.h", "api.rs"] {
        let mut cli = Command::new(env!("CARGO_BIN_EXE_oxel"));
        let gen_result = cli
            .current_dir(root)
            .args(["bindgen", input, "--library"])
            .arg(&lib)
            .args(["-o", "abi.oxel"])
            .output()
            .unwrap();
        assert!(
            gen_result.status.success(),
            "{}",
            String::from_utf8_lossy(&gen_result.stderr)
        );
        let binding = fs::read_to_string(root.join("abi.oxel")).unwrap();
        assert!(!binding.contains("unrelated"));
        let output = Command::new(env!("CARGO_BIN_EXE_oxel"))
            .current_dir(root)
            .args(["run", "main.oxel", "abi.oxel"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "30");
    }
    for unsupported in [
        "int old();",
        "int variadic(int, ...);",
        "int (*factory(int))(int);",
        "struct value {int x;}; struct value get(void);",
    ] {
        fs::write(root.join("bad.h"), unsupported).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_oxel"))
            .current_dir(root)
            .args(["bindgen", "bad.h", "--library", "probe"])
            .output()
            .unwrap();
        assert!(!result.status.success(), "{unsupported}");
        assert!(String::from_utf8_lossy(&result.stderr).contains("E0011"));
    }
}
