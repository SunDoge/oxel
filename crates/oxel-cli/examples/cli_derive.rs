//! Standalone experiment for the Rust-compatible subset of an Oxel CLI schema.
use std::{collections::HashSet, env, fmt::Write as _, fs, process::ExitCode};

use syn::{Fields, Ident, ItemStruct, LitInt, LitStr, Type, spanned::Spanned};

fn generate(source: &str) -> syn::Result<String> {
    let item: ItemStruct = syn::parse_str(source)?;
    let fail = |message| syn::Error::new(item.ident.span(), message);
    if item.attrs.len() != 1
        || !item.attrs[0].path().is_ident("derive")
        || item.attrs[0].parse_args::<Ident>()? != "CliArgs"
    {
        return Err(fail("expected #[derive(CliArgs)]"));
    }
    let Fields::Named(fields) = &item.fields else {
        return Err(fail("expected named fields"));
    };
    if !item.generics.params.is_empty() || item.generics.where_clause.is_some() {
        return Err(fail("generic CLI schemas are unsupported"));
    }
    let name = &item.ident;
    if !oxel_compiler::valid_identifier(&name.to_string()) {
        return Err(fail("expected an Oxel struct name"));
    }
    let mut decl = format!(
        "// Generated from the CLI schema.\nuse Std::Cli::{{command, flag, option, positional, run}};\n\nstruct {name} {{\n"
    );
    let mut setup = String::new();
    let mut values = String::new();
    let mut names = HashSet::new();
    for (i, field) in fields.named.iter().enumerate() {
        let id = field.ident.as_ref().unwrap();
        let error = |message| syn::Error::new(id.span(), message);
        if !oxel_compiler::valid_identifier(&id.to_string()) {
            return Err(error("expected an Oxel field name"));
        }
        if !names.insert(id) {
            return Err(error("duplicate field"));
        }
        let Type::Path(ty) = &field.ty else {
            return Err(error("expected a primitive CLI type"));
        };
        let ty = ty
            .path
            .get_ident()
            .ok_or_else(|| error("expected a primitive CLI type"))?
            .to_string();
        let mut positional = false;
        let mut help = None;
        let mut default = None;
        for attr in &field.attrs {
            if !attr.path().is_ident("arg") {
                return Err(syn::Error::new(attr.span(), "expected #[arg(...)]"));
            }
            attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("positional") && !positional {
                    positional = true;
                } else if meta.path.is_ident("default") && default.is_none() {
                    default = Some(meta.value()?.parse::<LitInt>()?.base10_parse::<i32>()?);
                } else if meta.path.is_ident("help") && help.is_none() {
                    help = Some(meta.value()?.parse::<LitStr>()?.value());
                } else {
                    return Err(meta.error("unknown or repeated arg setting"));
                }
                Ok(())
            })?;
        }
        let description = help.unwrap_or_default();
        if description
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
        {
            return Err(error("unsupported control character in help text"));
        }
        let help = serde_json::to_string(&description).unwrap();
        let long = format!("--{}", id.to_string().replace('_', "-"));
        if !positional && matches!(long.as_str(), "--help" | "--version") {
            return Err(error("option conflicts with a built-in option"));
        }
        let (binding, value) = match (positional, ty.as_str(), default) {
            (true, "string", None) => (
                format!("positional::<string>(cmd, \"{id}\", {help})"),
                format!("unwrap_or(parsed.GetValue::<string>(arg{i}), \"\")"),
            ),
            (false, "i32", Some(n)) => (
                format!("option(cmd, \"{long}\", {n}, {help})"),
                format!("parsed.GetValue(arg{i})"),
            ),
            (false, "bool", None) => (
                format!("flag(cmd, \"{long}\", {help})"),
                format!("parsed.GetValue(arg{i})"),
            ),
            _ => {
                return Err(error(
                    "expected a positional string, an i32 with default, or a bool flag",
                ));
            }
        };
        writeln!(decl, "    {id}: {ty},").unwrap();
        writeln!(setup, "    let arg{i} = {binding};").unwrap();
        writeln!(values, "            {id}: {value},").unwrap();
    }
    Ok(format!(
        "{decl}}}\n\nfn run_cli(argv: string[], description: string, action: System.Func<{name}, i32>) -> i32 {{\n    let cmd = command(description);\n{setup}    run(cmd, argv) |parsed| {{\n        action({name} {{\n{values}        }})\n    }}\n}}\n"
    ))
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [schema] = args.as_slice() else {
        eprintln!("usage: cli_derive SCHEMA");
        return ExitCode::FAILURE;
    };
    let result = fs::read_to_string(schema)
        .map_err(|e| e.to_string())
        .and_then(|source| {
            generate(&source).map_err(|e| {
                let start = e.span().start();
                format!(
                    "{}:{}:{}: {e}",
                    std::path::Path::new(schema).display(),
                    start.line,
                    start.column + 1
                )
            })
        });
    match result {
        Ok(module) => {
            print!("{module}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_matches_checked_in_expansion() {
        assert_eq!(
            generate(include_str!(
                "../../../examples/argparse_derive/schema.oxel.in"
            ))
            .unwrap(),
            include_str!("../../../examples/argparse_derive/args.generated.oxel")
        );
    }

    #[test]
    fn rejects_ambiguous_or_unsupported_fields() {
        for field in [
            "help: bool",
            "rank: i32",
            "#[arg(positional)] value: bool",
            "#[arg(default = 1, default = 2)] rank: i32",
            "a: bool, a: bool",
        ] {
            assert!(
                generate(&format!("#[derive(CliArgs)] struct Settings {{ {field} }}")).is_err()
            );
        }
    }
}
