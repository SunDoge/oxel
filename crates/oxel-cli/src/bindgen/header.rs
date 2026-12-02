//! Import function prototypes from the main header of a Clang C17 translation unit.
use oxel::Span;
use serde_json::Value;
use std::{
    collections::HashMap,
    fmt::Write,
    path::Path,
    process::{Command, Stdio},
};

type Error = (Span, String);

fn clang(args: &[&str], file: &Path) -> Result<Vec<u8>, Error> {
    let output = Command::new("clang")
        .args(args)
        .arg(file)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| {
            (
                Span::default(),
                format!("C header binding generation requires clang on PATH: {e}"),
            )
        })?;
    if !output.status.success() {
        return Err((
            Span::default(),
            format!("clang: {}", String::from_utf8_lossy(&output.stderr).trim()),
        ));
    }
    Ok(output.stdout)
}

struct Types<'a> {
    aliases: HashMap<&'a str, &'a str>,
    widths: HashMap<&'a str, &'a str>,
}

impl<'a> Types<'a> {
    fn lower(&self, mut name: &'a str) -> Option<&'static str> {
        // Cap alias expansion even for malformed frontend output.
        for _ in 0..128 {
            name = name.trim();
            if let Some(rest) = name
                .strip_prefix("const ")
                .or_else(|| name.strip_prefix("volatile "))
            {
                name = rest;
                continue;
            }
            if let Some(next) = self.aliases.get(name) {
                name = next;
                continue;
            }
            if name.ends_with('*')
                && name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_ *".contains(&c))
                && !name.contains("__")
            {
                return Some("nint");
            }
            let unsigned = name.starts_with("unsigned ");
            let base = name
                .strip_prefix("unsigned ")
                .or_else(|| name.strip_prefix("signed "))
                .unwrap_or(name);
            let bytes = match base {
                "void" => return Some("void"),
                "float" => return Some("f32"),
                "double" => return Some("f64"),
                "char" if name != "char" => "1",
                "short" => self.widths.get("__SIZEOF_SHORT__")?,
                "int" => self.widths.get("__SIZEOF_INT__")?,
                "long" => self.widths.get("__SIZEOF_LONG__")?,
                "long long" => self.widths.get("__SIZEOF_LONG_LONG__")?,
                _ => return None,
            };
            return match (unsigned, bytes) {
                (false, "1") => Some("i8"),
                (true, "1") => Some("u8"),
                (false, "2") => Some("i16"),
                (true, "2") => Some("u16"),
                (false, "4") => Some("i32"),
                (true, "4") => Some("u32"),
                (false, "8") => Some("i64"),
                (true, "8") => Some("u64"),
                _ => None,
            };
        }
        None
    }
}

pub(super) fn generate(source: &Path, library: &str) -> Result<String, Error> {
    let file = source
        .canonicalize()
        .map_err(|e| (Span::default(), e.to_string()))?;
    let ast: Value = serde_json::from_slice(&clang(
        &[
            "-x",
            "c",
            "-std=c17",
            "-fsyntax-only",
            "-Xclang",
            "-ast-dump=json",
        ],
        &file,
    )?)
    .map_err(|e| (Span::default(), format!("invalid clang AST: {e}")))?;
    let macros = clang(&["-x", "c", "-std=c17", "-dM", "-E"], Path::new("-"))?;
    let macros = String::from_utf8_lossy(&macros);
    let mut types = Types {
        aliases: HashMap::new(),
        widths: macros
            .lines()
            .filter_map(|line| line.strip_prefix("#define ")?.split_once(' '))
            .collect(),
    };
    if types.widths.get("__CHAR_BIT__") != Some(&"8")
        || types.widths.get("__SIZEOF_FLOAT__") != Some(&"4")
        || types.widths.get("__SIZEOF_DOUBLE__") != Some(&"8")
    {
        return Err((Span::default(), "unsupported C scalar widths".into()));
    }
    let mut generated = String::new();
    let mut seen = HashMap::new();
    for node in ast["inner"].as_array().into_iter().flatten() {
        let name = node["name"].as_str().unwrap_or("");
        let ty = &node["type"];
        if node["kind"] == "TypedefDecl" {
            if let Some(base) = ty["desugaredQualType"].as_str().or(ty["qualType"].as_str()) {
                types.aliases.insert(name, base);
            }
            continue;
        }
        if node["kind"] != "FunctionDecl"
            || node["isImplicit"] == true
            || node["storageClass"] == "static"
            || node["inline"] == true
        {
            continue;
        }
        let loc = node["loc"].get("expansionLoc").unwrap_or(&node["loc"]);
        if loc.get("includedFrom").is_some() || loc.get("offset").is_none() {
            continue;
        }
        let start = loc["offset"].as_u64().unwrap_or(0) as usize;
        let span = Span {
            start,
            end: start + loc["tokLen"].as_u64().unwrap_or(0) as usize,
        };
        let error = |why: &str| (span, format!("cannot bind C function '{name}': {why}"));
        if !oxel::valid_identifier(name) || name == "_" {
            return Err(error("invalid Oxel identifier"));
        }
        let signature = ty["qualType"]
            .as_str()
            .ok_or_else(|| error("missing prototype"))?;
        let (result, params) = signature
            .split_once('(')
            .ok_or_else(|| error("expected a function prototype"))?;
        if params == ")"
            || !params.ends_with(')')
            || params[..params.len() - 1].contains(['(', ')'])
            || signature.contains("__attribute__")
            || node["variadic"] == true
        {
            return Err(error(
                "expected a fixed C calling convention prototype; use (void) for zero parameters",
            ));
        }
        let result = types
            .lower(result)
            .ok_or_else(|| error(&format!("unsupported result type '{result}'")))?;
        let mut args = Vec::new();
        for child in node["inner"].as_array().into_iter().flatten() {
            match child["kind"].as_str() {
                Some("ParmVarDecl") => {
                    if child
                        .get("inner")
                        .is_some_and(|v| v.as_array().is_some_and(|v| !v.is_empty()))
                    {
                        return Err(error("unsupported attributed parameter"));
                    }
                    let spelling = child["type"]["qualType"].as_str().unwrap_or("");
                    let t = types.lower(spelling).ok_or_else(|| {
                        error(&format!("unsupported parameter type '{spelling}'"))
                    })?;
                    args.push(t);
                }
                Some(
                    "VisibilityAttr"
                    | "DLLExportAttr"
                    | "DLLImportAttr"
                    | "WarnUnusedResultAttr"
                    | "DeprecatedAttr",
                ) => {}
                _ => return Err(error("unsupported function attribute or definition")),
            }
        }
        if let Some(previous) = seen.insert(name, (result, args.clone())) {
            if previous != (result, args) {
                return Err(error("conflicting declarations"));
            }
            continue;
        }
        let params = args
            .iter()
            .enumerate()
            .map(|(i, t)| format!("arg{i}: {t}"))
            .collect::<Vec<_>>()
            .join(", ");
        write!(generated, "extern \"C\" fn {name}({params})").unwrap();
        if result != "void" {
            write!(generated, " -> {result}").unwrap();
        }
        writeln!(generated, " = {};", super::string_literal(library)).unwrap();
    }
    if generated.is_empty() {
        return Err((
            Span::default(),
            "no external C function prototypes in header".into(),
        ));
    }
    Ok(generated)
}
