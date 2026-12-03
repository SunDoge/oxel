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
        "--rust-output",
        "target/batch.shim.rs",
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
    bridge_round_trip(false);
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "requires the .NET Native AOT linker toolchain"]
fn bridges_nested_rust_values_under_static_aot() {
    bridge_round_trip(true);
}

#[cfg(target_os = "linux")]
fn bridge_round_trip(native: bool) {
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


pub struct Sample<T = i32> { value: T }
pub enum Notice<T> {
    Missing,
    Received { message: Sample<T>, urgent: bool },
}
type Maybe<T> = Option<T>;
type Counter = Sample<i32>;

/// oxel: bridge
pub fn take_count(value: Counter) -> Sample { Sample { value: value.value + 1 } }

/// oxel: bridge
pub fn publish_notice(value: Notice<bool>) -> Maybe<Sample<bool>> {
    match value {
        Notice::Missing => None,
        Notice::Received { message, urgent } => Some(Sample { value: message.value && urgent }),
    }
}

/// oxel: bridge
pub fn read_counts(pair: Sample<Sample<i32>>) -> i32 { pair.value.value }

/// oxel: bridge
pub fn nested(value: Maybe<Maybe<i32>>) -> i32 { value.flatten().unwrap_or(-1) }

pub struct Marker;
pub struct Pair(u16, bool);
type Scores = [u32; 3];
type Verdict = Result<Option<Bounds>, i32>;

pub struct Packet {
    pair: Pair,
    event: Option<Event>,
    marker: Marker,
    scores: Scores,
    switches: [bool; 2],
}

#[repr(C)]
pub struct Envelope {
    packet: Packet,
    verdict: Verdict,
}

/// oxel: bridge
pub fn round_trip(value: Envelope) -> Result<Envelope, i32> {
    if value.packet.pair.1 { Ok(value) } else { Err(-71) }
}

/// oxel: bridge
pub fn invert(value: bool) -> bool { !value }

/// oxel: bridge
pub fn accept(value: bool) -> Result<(), i32> {
    if value { Ok(()) } else { Err(-22) }
}

/// oxel: bridge
pub fn reverse_bytes(value: [u8; 2]) -> [u8; 2] { let [first, second] = value; [second, first] }

/// oxel: bridge
pub fn empty_bytes(value: [u8; 0]) -> [u8; 0] { value }


pub struct Message {
    label: String,
    bytes: std::vec::Vec<u8>,
}

pub enum Transfer { Empty, Deliver(Message) }

/// oxel: bridge
pub fn exchange(value: Transfer) -> Result<Message, String> {
    match value {
        Transfer::Empty => Err("missing 🌱".into()),
        Transfer::Deliver(mut message) => {
            message.label.push('✓');
            message.bytes.reverse();
            Ok(message)
        }
    }
}

/// oxel: bridge
pub fn echo_string(value: std::string::String) -> String { value }

/// oxel: bridge
pub fn assert_pair(value: String, pair: [u8; 2]) {
    assert_eq!(value, "payload");
    assert_eq!(pair, [20, 30]);
}


/// oxel: bridge
pub fn reverse_messages(mut value: Vec<Message>) -> Vec<Message> {
    value.reverse();
    value
}

/// oxel: bridge
pub fn reverse_floats(mut value: Vec<f32>) -> Vec<f32> { value.reverse(); value }

/// oxel: bridge
pub fn mirror_rows(value: Vec<Vec<i32>>) -> Vec<Vec<i32>> { value }

/// oxel: bridge
pub fn labels(value: Vec<Option<String>>) -> Vec<Option<String>> { value }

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
    let messages = reverse_messages([
        Message { label: "first", bytes: [254, 3] },
        Message { label: "second 🌱", bytes: [] },
    ]);
    assert(messages.Length == 2);
    assert(messages[0].label == "second 🌱");
    assert(messages[0].bytes.Length == 0);
    assert(messages[1].bytes[0] == 254);
    assert(reverse_messages([]).Length == 0);
    assert(reverse_floats([]).Length == 0);
    let floats = reverse_floats([-1.5, 0.25]);
    assert(floats.Length == 2);
    assert(floats[0] == 0.25);
    assert(floats[1] == -1.5);
    let rows = mirror_rows([[10, -15], [], [27]]);
    assert(rows.Length == 3);
    assert(rows[0][1] == -15);
    assert(rows[1].Length == 0);
    assert(rows[2][0] == 27);
    let words = labels([Option.None, Option.Some("雪")]);
    match words[0] {
        None => {},
        _ => assert(false),
    }
    match words[1] {
        Some(value) => assert(value == "雪"),
        _ => assert(false),
    }
    assert(echo_string("") == "");
    assert(echo_string("雪\0🙂") == "雪\0🙂");
    match exchange(Transfer.Empty) {
        Err(error) => assert(error == "missing 🌱"),
        _ => assert(false),
    }
    match exchange(Transfer.Deliver(Message { label: "雪\0", bytes: [0, 255, 8] })) {
        Ok(message) => {
            assert(message.label == "雪\0✓");
            assert(message.bytes.Length == 3);
            assert(message.bytes[0] == 8);
            assert(message.bytes[1] == 255);
        },
        _ => assert(false),
    }
    match exchange(Transfer.Deliver(Message { label: "", bytes: [] })) {
        Ok(message) => assert(message.bytes.Length == 0),
        _ => assert(false),
    }
    let mut failed = false;
    try {
        assert_pair("payload", [20]);
    } catch (_: System.Exception) {
        failed = true;
    }
    assert(failed);
    assert_pair("payload", [20, 30]);
    assert(take_count(Sample_i32 { value: 41 }).value == 42);
    let bool_sample = Sample_bool { value: true };
    match publish_notice(Notice_bool.Received(bool_sample, false)) {
        Some(value) => assert(!value.value),
        _ => assert(false),
    }
    match publish_notice(Notice_bool.Missing) {
        None => {},
        _ => assert(false),
    }
    let sample = Sample_i32 { value: 29 };
    assert(read_counts(Sample_Sample_i32 { value: sample }) == 29);
    assert(nested(Option.Some(Option.Some(72))) == 72);
    assert(nested(Option.Some(Option.None)) == -1);
    assert(invert(false));
    assert(!invert(true));
    match accept(true) {
        Ok(_) => {},
        _ => assert(false),
    }
    match accept(false) {
        Err(code) => assert(code == -22),
        _ => assert(false),
    }
    let reversed = reverse_bytes([4, 8]);
    assert(reversed[0] == 8);
    assert(reversed[1] == 4);
    assert(empty_bytes([]).Length == 0);
    let packet = Packet {
        pair: Pair { field_0: 12, field_1: true },
        event: Option.Some(Event.Range(Bounds { low: -22, high: 34 }, 2)),
        marker: Marker {},
        scores: [9, 15, 24],
        switches: [true, false],
    };
    let envelope = Envelope {
        packet,
        verdict: Result.Ok(Option.Some(Bounds { low: 6, high: 9 })),
    };
    match round_trip(envelope) {
        Ok(value) => {
            assert(value.packet.pair.field_0 == 12);
            assert(value.packet.pair.field_1);
            assert(value.packet.scores[2] == 24);
            assert(value.packet.switches[0]);
            assert(!value.packet.switches[1]);
            match value.packet.event {
                Some(Range(bounds, offset)) => {
                    assert(bounds.low == -22);
                    assert(offset == 2);
                },
                _ => assert(false),
            }
            match value.verdict {
                Ok(Some(bounds)) => assert(bounds.high == 9),
                _ => assert(false),
            }
        },
        _ => assert(false),
    }
    let denied = Packet {
        pair: Pair { field_0: 0, field_1: false },
        event: Option.None,
        marker: Marker {},
        scores: [9, 15, 24],
        switches: [true, false],
    };
    match round_trip(Envelope { packet: denied, verdict: Result.Err(-1) }) {
        Err(code) => assert(code == -71),
        _ => assert(false),
    }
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
        "[package]\nframework = true\nname = 'probe'\nsources = ['main.oxel', 'ffi.oxel']\n[native.probe]\ndynamic = 'libprobe.so'\nstatic = ['libprobe.a']\n",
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
        if native {
            "--crate-type=staticlib"
        } else {
            "--crate-type=cdylib"
        },
        "abi.rs",
        "-o",
        if native { "libprobe.a" } else { "libprobe.so" },
        "-Dwarnings",
    ]));
    if native {
        let artifact = String::from_utf8(success(oxel(root).arg("publish"))).unwrap();
        success(&mut Command::new(root.join(artifact.trim())));
    } else {
        success(oxel(root).args(["run", "--manifest-path", "oxel.toml"]));
    }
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

#[test]
fn cargo_native_library_calls_work_from_oxel_and_csharp() {
    let folder = tempfile::tempdir().unwrap();
    let root = &folder.path().join("wrapper & 100%");
    let native = root.join("native");
    fs::create_dir_all(native.join("src")).unwrap();
    fs::write(
        native.join("Cargo.toml"),
        r#"
        [package]
        name = "native-math-fixture"
        version = "0.1.0"
        edition = "2024"

        [lib]
        name = "oxel_native_math"
        crate-type = ["cdylib", "staticlib"]
        "#,
    )
    .unwrap();
    fs::write(
        native.join("Cargo.lock"),
        "version = 4\n[[package]]\nname = \"native-math-fixture\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    let source = native.join("src/lib.rs");
    let abi = r#"
        /// oxel: callback callback
        #[unsafe(no_mangle)]
        pub extern "C" fn transform(value: i32, callback: extern "C" fn(i32) -> i32) -> i32 {
            callback(value) + 1
        }
    "#;
    fs::write(&source, abi).unwrap();
    success(oxel(root).args([
        "bindgen",
        "native/src/lib.rs",
        "--library",
        "oxel_native_math",
        "-o",
        "bindings.oxel",
    ]));
    let manifest = r#"
        [package]
        name = "Samples.NativeMath"
        kind = "library"
        framework = true
        sources = ["bindings.oxel", "facade.oxel"]

        [native.oxel_native_math]
        cargo = "native/Cargo.toml"
    "#;
    fs::write(root.join("oxel.toml"), manifest).unwrap();
    fs::write(
        root.join("facade.oxel"),
        "fn Transform(n: i32, mapper: fn(i32) -> i32) -> i32 { transform(n, mapper) }",
    )
    .unwrap();

    let rust_output = folder.path().join("cargo-artifacts");
    let project = || {
        let mut cli = oxel(root);
        cli.env("CARGO_TARGET_DIR", &rust_output);
        cli
    };
    success(project().arg("check"));
    assert!(!rust_output.exists());

    let consumer = folder.path().join("consumer");
    fs::create_dir(&consumer).unwrap();
    let props = consumer.join("Oxel.NativeMath.props");
    let build = || {
        let path = String::from_utf8(success(
            project().args(["compile", "--msbuild-props"]).arg(&props),
        ))
        .unwrap();
        root.join(path.trim())
    };
    let assembly = build();
    let native_name = format!(
        "{}oxel_native_math{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    assert!(assembly.with_file_name(&native_name).is_file());

    fs::write(
        consumer.join("Consumer.csproj"),
        r#"<Project Sdk="Microsoft.NET.Sdk">
          <PropertyGroup>
            <OutputType>Exe</OutputType>
            <TargetFramework>net10.0</TargetFramework>
          </PropertyGroup>
          <Import Project="Oxel.NativeMath.props" />
        </Project>"#,
    )
    .unwrap();
    fs::write(
        consumer.join("Program.cs"),
        "System.Console.WriteLine(Samples.NativeMath.Program.Transform(10, n => n * 3));",
    )
    .unwrap();
    let run = || {
        let output = success(Command::new("dotnet").current_dir(&consumer).args([
            "run",
            "--project",
            "Consumer.csproj",
        ]));
        String::from_utf8(output).unwrap().trim().to_owned()
    };
    assert_eq!(run(), "31");

    fs::write(&source, abi.replace("+ 1", "+ 2")).unwrap();
    let updated = build();
    assert_ne!(updated, assembly);
    assert_eq!(run(), "32");
    let publish = consumer.join("publish");
    success(
        Command::new("dotnet")
            .current_dir(&consumer)
            .args(["publish", "Consumer.csproj", "--output"])
            .arg(&publish),
    );
    assert!(publish.join(&native_name).is_file());
    assert_eq!(
        String::from_utf8(success(
            Command::new("dotnet").arg(publish.join("Consumer.dll"))
        ))
        .unwrap()
        .trim(),
        "32"
    );

    let app = manifest
        .replace("kind = \"library\"", "kind = \"executable\"")
        .replace("\"facade.oxel\"]", "\"facade.oxel\", \"main.oxel\"]");
    fs::write(root.join("oxel.toml"), app).unwrap();
    fs::write(
        root.join("main.oxel"),
        "fn main() { println(Transform(10, |n| { n * 3 })); }",
    )
    .unwrap();
    let output = String::from_utf8(success(project().arg("run"))).unwrap();
    assert_eq!(output.trim(), "32");
}
