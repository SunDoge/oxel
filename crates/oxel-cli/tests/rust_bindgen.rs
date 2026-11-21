use std::{fs, path::Path, process::Command};

const ABI: &str = include_str!("../../../examples/rust_bindgen/abi.rs");
const APP: &str = include_str!("../../../examples/rust_bindgen/main.oxel");

fn oxel(directory: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_oxel"));
    command.current_dir(directory);
    command
}

fn success(command: &mut Command) -> Vec<u8> {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{command:?}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

#[test]
fn generates_reproducible_oxel_bindings_without_rustc_or_dotnet() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let rust = format!(
        r#"{ABI}
#[repr(C)]
struct Pair {{ p: Point, q: Point }}

#[unsafe(no_mangle)]
pub extern "C" fn read_pair(input: Pair) -> i32 {{ input.p.x }}

#[repr(C)]
struct Unused {{ address: *mut u8 }}

/// oxel: skip
#[unsafe(no_mangle)]
pub extern "C" fn raw_pointer() -> *mut u8 {{ std::ptr::null_mut() }}
"#,
    );
    fs::write(root.join("abi.rs"), rust).unwrap();
    fs::write(root.join("main.oxel"), APP).unwrap();
    let generate = || {
        let mut command = oxel(root);
        command
            .env("PATH", "")
            .args(["bindgen", "abi.rs", "--library", "oxel_rust_math"]);
        command
    };

    let bindings = String::from_utf8(success(&mut generate())).unwrap();
    assert!(bindings.contains("struct Point {\n    x: i32,\n    y: i32,"));
    assert!(bindings.contains("fn translate(point: Point, dx: i32, dy: i32) -> Point = \"oxel_rust_math\" as \"oxel_rust_translate\";"));
    assert!(bindings.contains("fn increment(ref value: i32, out previous: i32)"));
    assert!(bindings.contains("fn text_bytes(utf8 text: string?)"));
    assert!(bindings.contains("struct Pair {\n    p: Point,\n    q: Point,"));
    assert!(!bindings.contains("Unused"));
    assert!(!bindings.contains("raw_pointer"));
    success(generate().args(["-o", "bindings.oxel"]));
    assert_eq!(
        fs::read_to_string(root.join("bindings.oxel")).unwrap(),
        bindings
    );
    success(
        oxel(root)
            .env("PATH", "")
            .args(["check", "main.oxel", "bindings.oxel"]),
    );
}

#[test]
fn reports_unsupported_abi_and_preserves_the_previous_output() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let source = root.join("abi.rs");
    let bindings = root.join("bindings.oxel");
    fs::write(&bindings, "existing output").unwrap();

    for (abi, message) in [
        (
            "#[repr(C, u32)]\npub enum Shape { A(f32), B(u32) }\n#[unsafe(no_mangle)]\npub extern \"C\" fn run() -> Shape { Shape::A(1.0) }",
            "matching payload layouts",
        ),
        (
            "#[unsafe(no_mangle)]\npub extern \"C\" fn run(ptr: *mut i32) {}",
            "pointer parameter needs an explicit",
        ),
        (
            "#[doc = \"oxel: out missing\"]\n#[unsafe(no_mangle)]\npub extern \"C\" fn run(n: i32) {}",
            "no ABI parameter named 'missing'",
        ),
        (
            "/// oxel: ref ptr\n#[unsafe(no_mangle)]\npub extern \"C\" fn run(ptr: *const i32) {}",
            "require a *mut parameter",
        ),
        (
            "#[repr(C, packed)]\npub struct Point { x: i32 }\n#[unsafe(no_mangle)]\npub extern \"C\" fn run(p: Point) {}",
            "default layout and alignment",
        ),
        (
            "#[cfg_attr(unix, unsafe(no_mangle))]\npub extern \"C\" fn run() {}",
            "conditional Rust ABI declarations",
        ),
        (
            "#[unsafe(no_mangle)]\npub extern \"C\" fn run() -> u128 { 0 }",
            "expected a fixed-width number",
        ),
        (
            "type i32 = u64;\n#[unsafe(no_mangle)]\npub extern \"C\" fn run() -> i32 { 0 }",
            "cannot shadow a fixed-width primitive",
        ),
        (
            "/// oxel: buffer input len\n#[unsafe(no_mangle)]\npub extern \"C\" fn run(input: *const u8, tag: u32, len: u32) {}",
            "immediately follow its pointer",
        ),
        (
            "/// oxel: buffer_mut input len\n#[unsafe(no_mangle)]\npub extern \"C\" fn run(input: *const u8, len: u32) {}",
            "buffer_mut requires *mut",
        ),
        (
            "/// oxel: buffer input len\n#[unsafe(no_mangle)]\npub extern \"C\" fn run(input: *const u8, len: i32) {}",
            "must be usize, u32 or u64",
        ),
        (
            "/// oxel: callback handler\n#[unsafe(no_mangle)]\npub extern \"C\" fn run(handler: fn(i32) -> i32) {}",
            "requires an extern \"C\" function pointer",
        ),
        (
            "/// oxel: address data\n#[unsafe(no_mangle)]\npub extern \"C\" fn run(data: *const [u8]) {}",
            "expected a thin address",
        ),
    ] {
        fs::write(&source, abi).unwrap();
        let result = oxel(root)
            .args([
                "bindgen",
                "abi.rs",
                "--library",
                "test",
                "-o",
                "bindings.oxel",
                "--diagnostic-format",
                "json",
            ])
            .output()
            .unwrap();
        assert!(!result.status.success(), "{abi}");
        assert!(result.stdout.is_empty());
        let error: serde_json::Value = serde_json::from_slice(&result.stderr).unwrap();
        assert_eq!(error["code"], "E0011");
        assert_eq!(error["file"], "abi.rs");
        assert!(error["range"]["end"].as_u64().unwrap() > 0, "{error}");
        assert!(
            error["message"].as_str().unwrap().contains(message),
            "{error}"
        );
        assert_eq!(fs::read_to_string(&bindings).unwrap(), "existing output");
    }

    fs::write(&source, ABI).unwrap();
    let result = oxel(root)
        .args(["bindgen", "abi.rs", "--library", "test", "-o", "./abi.rs"])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert_eq!(fs::read_to_string(source).unwrap(), ABI);
}

#[test]
fn generates_buffer_widths_and_borrows_the_callback_pointer_layout() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    fs::write(
        root.join("abi.rs"),
        r#"
#[repr(C)]
pub struct Event { address: *mut core::ffi::c_void, length: usize }
type Notify = unsafe extern "C" fn(*const Event);
/// oxel: buffer commands length
/// oxel: callback notify
#[unsafe(no_mangle)]
pub extern "C" fn process(commands: *const Event, length: u64, notify: Option<Notify>) {}
"#,
    )
    .unwrap();
    let bindings = String::from_utf8(success(oxel(root).env("PATH", "").args([
        "bindgen",
        "abi.rs",
        "--library",
        "test",
    ])))
    .unwrap();
    assert!(bindings.contains("struct Event {\n    address: nint,\n    length: nuint,"));
    assert!(
        bindings
            .contains("process(buffer64 commands: Event[], callback notify: System.Action<nint>?)")
    );
}

#[cfg(target_os = "linux")]
#[test]
fn calls_rust_with_generated_batch_buffers_and_retained_callbacks() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    fs::create_dir(root.join("target")).unwrap();
    for (name, source) in [
        (
            "abi.rs",
            include_str!("../../../examples/rust_bindgen/batch/abi.rs"),
        ),
        (
            "main.oxel",
            include_str!("../../../examples/rust_bindgen/batch/main.oxel"),
        ),
        (
            "oxel.toml",
            include_str!("../../../examples/rust_bindgen/batch/oxel.toml"),
        ),
    ] {
        fs::write(root.join(name), source).unwrap();
    }
    success(Command::new("rustc").current_dir(root).args([
        "--crate-type",
        "cdylib",
        "--edition",
        "2024",
        "abi.rs",
        "-o",
        "target/liboxel_rust_batch.so",
    ]));
    success(oxel(root).args([
        "bindgen",
        "abi.rs",
        "--library",
        "oxel_rust_batch",
        "-o",
        "target/batch.ffi.oxel",
    ]));
    let output = success(oxel(root).env_remove("LD_LIBRARY_PATH").arg("run"));
    let output = String::from_utf8(output).unwrap();
    assert_eq!(
        output.lines().collect::<Vec<_>>(),
        ["30", "15", "0", "65", "-1", "42", "-1"]
    );
}

#[cfg(target_os = "linux")]
#[test]
fn calls_generated_bindings_in_a_rust_cdylib() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    fs::create_dir(root.join("target")).unwrap();
    fs::write(root.join("abi.rs"), ABI).unwrap();
    fs::write(root.join("main.oxel"), APP).unwrap();
    fs::write(
        root.join("oxel.toml"),
        include_str!("../../../examples/rust_bindgen/oxel.toml"),
    )
    .unwrap();
    success(Command::new("rustc").current_dir(root).args([
        "--crate-type",
        "cdylib",
        "--edition",
        "2024",
        "abi.rs",
        "-o",
        "target/liboxel_rust_math.so",
    ]));
    success(oxel(root).args([
        "bindgen",
        "abi.rs",
        "--library",
        "oxel_rust_math",
        "-o",
        "target/math.ffi.oxel",
    ]));
    let output = success(oxel(root).env_remove("LD_LIBRARY_PATH").arg("run"));
    let output = String::from_utf8(output).unwrap();
    assert_eq!(
        output.lines().collect::<Vec<_>>(),
        ["30", "29", "42", "6", "-1"]
    );
}

#[test]
#[cfg(target_os = "linux")]
fn maps_rust_tagged_enums_and_results_to_oxel() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    fs::write(
        root.join("abi.rs"),
        r#"
#[repr(C, u32)]
pub enum Response {
    Ok(u32),
    Err(i32),
}

#[unsafe(no_mangle)]
pub extern "C" fn probe(code: i32) -> Response {
    if code < 0 { Response::Err(code) } else { Response::Ok(u32::MAX) }
}

#[repr(C)]
pub struct Bounds { pub min: i64, pub max: i64 }

#[repr(C, u32)]
pub enum Event {
    Missing,
    New { channel: u8, bounds: Bounds },
    Updated(u8, Bounds),
}

#[unsafe(no_mangle)]
pub extern "C" fn event(kind: u32) -> Event {
    let bounds = Bounds { min: -87, max: 127 };
    match kind {
        1 => Event::New { channel: 12, bounds },
        2 => Event::Updated(18, bounds),
        _ => Event::Missing,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn latest_event() -> Event {
    event(2)
}

#[repr(C, u32)]
pub enum BoundsResult { Ok(Bounds), Err(Bounds) }

#[unsafe(no_mangle)]
pub extern "C" fn bounds_result(ok: u32) -> BoundsResult {
    if ok == 1 {
        BoundsResult::Ok(Bounds { min: 5, max: 10 })
    } else {
        BoundsResult::Err(Bounds { min: -5, max: -1 })
    }
}
"#,
    )
    .unwrap();
    fs::write(
        root.join("main.oxel"),
        r#"
fn forward(code: i32) -> Result<u32, i32> {
    let payload = probe(code)?;
    Result.Ok(payload)
}

fn main() {
    match event(0) {
        Missing => {},
        _ => assert(false),
    }
    match event(1) {
        New(channel, bounds) => {
            assert(channel == 12);
            assert(bounds.min == -87);
        },
        _ => assert(false),
    }
    match latest_event() {
        Updated(channel, bounds) => {
            assert(channel == 18);
            assert(bounds.max == 127);
        },
        _ => assert(false),
    }
    match bounds_result(1) {
        Ok(bounds) => assert(bounds.max == 10),
        Err(_) => assert(false),
    }
    match bounds_result(0) {
        Err(bounds) => assert(bounds.min == -5),
        Ok(_) => assert(false),
    }
    match forward(0) {
        Ok(value) => assert(value == 4294967295 as u32),
        Err(_) => assert(false),
    }
    match forward(-17) {
        Ok(_) => assert(false),
        Err(error) => assert(error == -17),
    }
}
"#,
    )
    .unwrap();
    fs::write(
        root.join("oxel.toml"),
        "[package]\nname = 'probe'\nsources = ['main.oxel', 'ffi.oxel']\nnative_libraries = ['libprobe.so']\n",
    )
    .unwrap();
    success(Command::new("rustc").current_dir(root).args([
        "--edition=2024",
        "--crate-type=cdylib",
        "abi.rs",
        "-o",
        "libprobe.so",
    ]));
    success(oxel(root).args(["bindgen", "abi.rs", "--library", "probe", "-o", "ffi.oxel"]));
    success(oxel(root).args(["run", "--manifest-path", "oxel.toml"]));
}

#[test]
#[cfg(target_os = "linux")]
fn bridges_distinct_enum_payloads_and_enum_arguments() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    fs::write(
        root.join("abi.rs"),
        r#"
#[repr(C)]
pub struct Bounds { pub low: i64, pub high: i64 }

pub enum Event {
    Idle,
    Weight(f32),
    Range { bounds: Bounds, offset: i32 },
}

pub enum Response { Ok(Bounds), Err(i32) }

/// oxel: bridge
pub fn respond(event: Event) -> Response {
    match event {
        Event::Idle => Response::Err(-10),
        Event::Weight(value) => Response::Err(value as i32),
        Event::Range { bounds, offset } => Response::Ok(Bounds {
            low: bounds.low + i64::from(offset),
            high: bounds.high + i64::from(offset),
        }),
    }
}

/// oxel: bridge
pub fn echo(value: Event) -> Event { value }

/// oxel: bridge
pub fn from_optional(value: Option<Bounds>) -> core::result::Result<Bounds, i32> {
    value.ok_or(-21)
}

/// oxel: bridge
pub fn read_optional(index: i32) -> std::option::Option<i32> {
    (index >= 0).then_some(index)
}

include!("shim.rs");
"#,
    )
    .unwrap();
    fs::write(
        root.join("main.oxel"),
        r#"
fn forward(event: Event) -> Result<Bounds, i32> {
    let bounds = respond(event)?;
    Result.Ok(bounds)
}

fn main() {
    match forward(Event.Idle) {
        Err(code) => assert(code == -10),
        _ => assert(false),
    }
    match echo(Event.Weight(21.5 as f32)) {
        Weight(value) => assert(value == 21.5 as f32),
        _ => assert(false),
    }
    match from_optional(Option.None) {
        Err(code) => assert(code == -21),
        _ => assert(false),
    }
    match from_optional(Option.Some(Bounds { low: -11, high: 25 })) {
        Ok(bounds) => assert(bounds.low == -11),
        _ => assert(false),
    }
    match read_optional(99) {
        Some(value) => assert(value == 99),
        _ => assert(false),
    }
    match read_optional(-1) {
        None => {},
        _ => assert(false),
    }
    let input = Event.Range(Bounds { low: -4, high: 7 }, 12);
    match forward(input) {
        Ok(bounds) => {
            assert(bounds.low == 8);
            assert(bounds.high == 19);
        },
        _ => assert(false),
    }
}
"#,
    )
    .unwrap();
    fs::write(root.join("oxel.toml"),
        "[package]\nname = 'probe'\nsources = ['main.oxel', 'ffi.oxel']\nnative_libraries = ['libprobe.so']\n",
    ).unwrap();
    success(oxel(root).env("PATH", "").args([
        "bindgen",
        "abi.rs",
        "--library",
        "probe",
        "-o",
        "ffi.oxel",
        "--rust-output",
        "shim.rs",
    ]));
    success(Command::new("rustc").current_dir(root).args([
        "--edition=2024",
        "--crate-type=cdylib",
        "abi.rs",
        "-o",
        "libprobe.so",
        "-Dwarnings",
    ]));
    success(oxel(root).args(["run", "--manifest-path", "oxel.toml"]));
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "requires the .NET Native AOT linker toolchain"]
fn runs_the_same_rust_binding_with_jit_and_static_aot() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let abi = |amount| {
        format!(
            r#"
#[unsafe(no_mangle)]
pub extern "C" fn amount() -> i32 {{ {amount} }}
"#
        )
    };
    fs::write(root.join("abi.rs"), abi(30)).unwrap();
    fs::write(
        root.join("main.oxel"),
        "fn main() { System.Console.WriteLine(amount()); }\n",
    )
    .unwrap();
    let manifest = r#"
[package]
name = "probe"
sources = ["main.oxel", "ffi.oxel"]

[native.amount]
dynamic = "libamount.so"
static = ["libamount.a"]
"#;
    fs::write(root.join("oxel.toml"), manifest).unwrap();
    success(oxel(root).args(["bindgen", "abi.rs", "--library", "amount", "-o", "ffi.oxel"]));
    let build = |crate_type: &str, target: &str| {
        success(Command::new("rustc").current_dir(root).args([
            "--edition=2024",
            "--crate-type",
            crate_type,
            "abi.rs",
            "-o",
            target,
        ]))
    };
    build("cdylib", "libamount.so");
    assert_eq!(success(oxel(root).arg("run")), b"30\n");
    build("staticlib", "libamount.a");
    fs::remove_file(root.join("libamount.so")).unwrap();
    let publish = || {
        let artifact = String::from_utf8(success(oxel(root).arg("publish"))).unwrap();
        let artifact = root.join(artifact.trim());
        assert!(!artifact.with_file_name("libamount.so").exists());
        success(&mut Command::new(artifact))
    };
    assert_eq!(publish(), b"30\n");
    assert_eq!(publish(), b"30\n");
    fs::write(root.join("abi.rs"), abi(42)).unwrap();
    build("staticlib", "libamount.a");
    assert_eq!(publish(), b"42\n");
    fs::write(
        root.join("oxel.toml"),
        manifest.replace("name = \"probe\"", "name = \"probe\"\nframework = true"),
    )
    .unwrap();
    assert_eq!(publish(), b"42\n");
}
