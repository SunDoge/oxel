//! Generate Oxel declarations from native C ABI sources.

mod bridge;
mod extended;
mod header;
use std::{
    collections::{HashMap, HashSet},
    fmt::Write as _,
    fs,
    io::{self, Write as _},
    process::ExitCode,
};

use oxel::{Diagnostic, Span};
use proc_macro2::Span as RustSpan;
use syn::{
    Attribute, Expr, ExprLit, Fields, FnArg, Item, ItemFn, ItemStruct, Lit, Meta, Pat, ReturnType,
    Type, UseTree, Visibility, ext::IdentExt, spanned::Spanned,
};

use crate::{arguments::BindgenInputs, diagnostics::Format};

const ERROR: &str = "E0011";

pub(super) fn run(inputs: BindgenInputs, format: Format) -> ExitCode {
    let BindgenInputs {
        source,
        library,
        output,
        rust_output,
    } = inputs;
    if library.is_empty() || library.contains('\0') {
        return crate::arguments::usage_error(
            format,
            "a native library name must be nonempty and contain no NUL",
        );
    }

    let header = source.extension().is_some_and(|ext| ext == "h");
    if header && rust_output.is_some() {
        return format.error(&source, ERROR, "--rust-output requires a Rust input");
    }
    let contents = match fs::read_to_string(&source) {
        Ok(contents) => contents,
        Err(error) => {
            return format.error(
                &source,
                ERROR,
                format!("could not read native ABI source: {error}"),
            );
        }
    };
    let abi = contents.strip_prefix('\u{feff}').unwrap_or(&contents);
    let generated = if header {
        match header::generate(&source, &library) {
            Ok(oxel) => Ok(Bindings {
                oxel,
                rust: String::new(),
            }),
            Err((span, message)) => {
                format.print(&source, &contents, &Diagnostic::new(ERROR, span, message));
                return ExitCode::FAILURE;
            }
        }
    } else {
        generate(abi, &library, rust_output.is_some())
    };
    let bindings = match generated {
        Ok(bindings) => bindings,
        Err(error) => {
            let range = error.span().byte_range();
            let bom = contents.len() - abi.len();
            let span = Span {
                start: range.start + bom,
                end: range.end + bom,
            };
            format.print(
                &source,
                &contents,
                &Diagnostic::new(ERROR, span, error.to_string()),
            );
            return ExitCode::FAILURE;
        }
    };

    for path in output.iter().chain(&rust_output) {
        if path.file_name().is_none() {
            return format.error(path, ERROR, "the binding output must name a file");
        }
        if fs::canonicalize(path)
            .ok()
            .is_some_and(|path| fs::canonicalize(&source).is_ok_and(|source| path == source))
        {
            return format.error(
                path,
                ERROR,
                "the binding output cannot overwrite the ABI source",
            );
        }
    }
    if let (Some(oxel), Some(native)) = (&output, &rust_output)
        && output_path(oxel) == output_path(native)
    {
        return format.error(
            native,
            ERROR,
            "Oxel and Rust outputs must use different files",
        );
    }
    if let Some(path) = &rust_output
        && let Err(error) = crate::write_file(path, bindings.rust.as_bytes())
    {
        return format.error(
            path,
            ERROR,
            format!("could not write Rust adapters: {error}"),
        );
    }
    let result = match &output {
        Some(path) => crate::write_file(path, bindings.oxel.as_bytes()),
        None => io::stdout().lock().write_all(bindings.oxel.as_bytes()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => format.error(
            output.as_deref().unwrap_or(&source),
            ERROR,
            format!("could not write Oxel bindings: {error}"),
        ),
    }
}

fn output_path(path: &std::path::Path) -> std::path::PathBuf {
    if let Ok(path) = fs::canonicalize(path) {
        return path;
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    fs::canonicalize(parent).map_or_else(
        |_| path.to_owned(),
        |parent| parent.join(path.file_name().unwrap()),
    )
}

struct Bindings {
    oxel: String,
    rust: String,
}

fn generate(rust: &str, library: &str, bridge: bool) -> syn::Result<Bindings> {
    let file = syn::parse_str::<syn::File>(rust)?;
    reject_conditional(&file.attrs)?;
    for item in &file.items {
        let name = match item {
            Item::Enum(item) => &item.ident,
            Item::ExternCrate(item) => item.rename.as_ref().map_or(&item.ident, |(_, name)| name),
            Item::Mod(item) => &item.ident,
            Item::Struct(item) => &item.ident,
            Item::Trait(item) => &item.ident,
            Item::TraitAlias(item) => &item.ident,
            Item::Type(item) => &item.ident,
            Item::Union(item) => &item.ident,
            Item::Use(item) => {
                check_import(&item.tree, None)?;
                continue;
            }
            _ => continue,
        };
        check_primitive_name(name)?;
    }
    let structs: Vec<_> = file
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Struct(item) => Some(item),
            _ => None,
        })
        .collect();
    let mut definitions = HashMap::new();
    for &item in &structs {
        let name = item.ident.unraw().to_string();
        if definitions.insert(name.clone(), item).is_some() {
            return Err(syn::Error::new(
                item.ident.span(),
                format!("multiple Rust declarations of '{name}'"),
            ));
        }
    }

    let library = string_literal(library);
    let mut types = NativeTypes {
        definitions,
        generated_names: HashSet::new(),
        generated_enums: HashSet::new(),
        bridge: bridge.then(|| bridge::Adapters::new(rust, &library)),
        enums: file
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Enum(item) => Some((item.ident.unraw().to_string(), item)),
                _ => None,
            })
            .collect(),
        aliases: file
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Type(alias) => Some((alias.ident.unraw().to_string(), alias)),
                _ => None,
            })
            .collect(),
        used: HashSet::new(),
        pending: Vec::new(),
    };
    let mut functions = String::new();
    let mut names = HashSet::new();
    let mut symbols = HashSet::new();
    for item in &file.items {
        let Item::Fn(function) = item else { continue };
        let symbol = foreign_symbol(&function.attrs, &function.sig.ident)?;
        let bridge = has_bridge_annotation(&function.attrs);
        if symbol.is_none() && !bridge && !has_conditional_export(&function.attrs)? {
            continue;
        }
        let annotations = Annotations::read(&function.attrs)?;
        if annotations.skip {
            continue;
        }
        reject_conditional(&function.attrs)?;
        let symbol = match symbol {
            Some(symbol) => symbol,
            None if bridge => function.sig.ident.unraw().to_string(),
            None => continue,
        };
        let name = annotations.name.as_ref().map_or_else(
            || function.sig.ident.unraw().to_string(),
            |(name, _)| name.clone(),
        );
        let span = annotations
            .name
            .as_ref()
            .map_or(function.sig.ident.span(), |(_, span)| *span);
        check_name(&name, span)?;
        if !names.insert(name.clone()) {
            return Err(syn::Error::new(
                span,
                format!("duplicate Oxel binding name '{name}'"),
            ));
        }
        if !symbols.insert(symbol.clone()) {
            return Err(syn::Error::new(
                span,
                format!("duplicate native symbol '{symbol}'"),
            ));
        }
        write_function(
            &mut functions,
            function,
            &name,
            &symbol,
            &library,
            annotations,
            &mut types,
        )?;
    }
    if let Some(name) = types.generated_names.intersection(&names).min() {
        return Err(syn::Error::new(
            RustSpan::call_site(),
            format!("'{name}' conflicts with a generated native enum binding"),
        ));
    }
    if functions.is_empty() {
        return Err(syn::Error::new(
            RustSpan::call_site(),
            "no Rust C ABI exports found",
        ));
    }

    let mut layouts = HashMap::new();
    while let Some(name) = types.pending.pop() {
        let definition = types.definitions[&name];
        layouts.insert(name.clone(), write_struct(&name, definition, &mut types)?);
    }
    let mut output =
        String::from("// Generated by oxel bindgen. Edit the Rust ABI source and regenerate.\n\n");
    for item in structs {
        if let Some(layout) = layouts.remove(&item.ident.unraw().to_string()) {
            output.push_str(&layout);
        }
    }
    output.push_str(&functions);
    Ok(Bindings {
        oxel: output,
        rust: types
            .bridge
            .map(bridge::Adapters::finish)
            .unwrap_or_default(),
    })
}

fn foreign_symbol(attrs: &[Attribute], ident: &syn::Ident) -> syn::Result<Option<String>> {
    let mut symbol = None;
    for attr in attrs {
        let meta = if attr.path().is_ident("unsafe") {
            attr.parse_args::<Meta>()?
        } else {
            attr.meta.clone()
        };
        let name = if meta.path().is_ident("no_mangle") {
            if !matches!(meta, Meta::Path(_)) {
                return Err(syn::Error::new(
                    meta.span(),
                    "expected a bare no_mangle attribute",
                ));
            }
            ident.unraw().to_string()
        } else if meta.path().is_ident("export_name") {
            let name = attribute_string(&meta)?.value();
            if name.is_empty() || name.contains('\0') {
                return Err(syn::Error::new(
                    meta.span(),
                    "a native symbol must be nonempty and contain no NUL",
                ));
            }
            name
        } else {
            continue;
        };
        if symbol.replace(name).is_some() {
            return Err(syn::Error::new(
                attr.span(),
                "use a single Rust symbol export attribute",
            ));
        }
    }
    Ok(symbol)
}

fn has_conditional_export(attrs: &[Attribute]) -> syn::Result<bool> {
    fn exports(meta: &Meta) -> syn::Result<bool> {
        if meta.path().is_ident("cfg_attr") {
            let Meta::List(list) = meta else {
                return Err(syn::Error::new(
                    meta.span(),
                    "expected a cfg_attr argument list",
                ));
            };
            let args = list.parse_args_with(
                syn::punctuated::Punctuated::<Meta, syn::Token![,]>::parse_terminated,
            )?;
            for attribute in args.iter().skip(1) {
                if exports(attribute)? {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        if let Meta::List(list) = meta
            && meta.path().is_ident("unsafe")
        {
            return exports(&list.parse_args()?);
        }
        Ok(meta.path().is_ident("no_mangle") || meta.path().is_ident("export_name"))
    }

    for attr in attrs.iter().filter(|attr| attr.path().is_ident("cfg_attr")) {
        if exports(&attr.meta)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn attribute_string(meta: &Meta) -> syn::Result<&syn::LitStr> {
    if let Meta::NameValue(value) = meta
        && let Expr::Lit(ExprLit {
            lit: Lit::Str(value),
            ..
        }) = &value.value
    {
        return Ok(value);
    }
    Err(syn::Error::new(
        meta.span(),
        "expected an attribute with a string value",
    ))
}

enum Passing {
    Ref,
    Out,
    Utf8,
    Utf8Nullable,
    Address,
    Callback(bool),
    Buffer { length: String, write: bool },
}

#[derive(Default)]
struct Annotations {
    skip: bool,
    bridge: bool,
    name: Option<(String, RustSpan)>,
    parameters: HashMap<String, (Passing, RustSpan)>,
}

fn has_bridge_annotation(attrs: &[Attribute]) -> bool {
    attrs
        .iter()
        .filter(|attr| attr.path().is_ident("doc"))
        .any(|attr| {
            attribute_string(&attr.meta).is_ok_and(|doc| {
                doc.value()
                    .trim()
                    .strip_prefix("oxel:")
                    .is_some_and(|hint| hint.trim() == "bridge")
            })
        })
}

impl Annotations {
    fn read(attrs: &[Attribute]) -> syn::Result<Self> {
        let mut annotations = Self::default();
        for attr in attrs.iter().filter(|attr| attr.path().is_ident("doc")) {
            let Ok(doc) = attribute_string(&attr.meta) else {
                continue;
            };
            let value = doc.value();
            let Some(hint) = value.trim().strip_prefix("oxel:") else {
                continue;
            };
            let words: Vec<_> = hint.split_whitespace().collect();
            let span = doc.span();
            let parameter = match words.as_slice() {
                ["bridge"] if !annotations.bridge => {
                    annotations.bridge = true;
                    continue;
                }
                ["skip"] if !annotations.skip => {
                    annotations.skip = true;
                    continue;
                }
                ["rename", name] if annotations.name.is_none() => {
                    annotations.name = Some(((*name).into(), span));
                    continue;
                }
                [
                    mode @ ("ref" | "out" | "utf8" | "utf8_nullable" | "address" | "callback"
                    | "callback_retained"),
                    parameter,
                ] => {
                    let passing = match *mode {
                        "ref" => Passing::Ref,
                        "out" => Passing::Out,
                        "utf8" => Passing::Utf8,
                        "utf8_nullable" => Passing::Utf8Nullable,
                        "address" => Passing::Address,
                        _ => Passing::Callback(*mode == "callback_retained"),
                    };
                    (*parameter, passing)
                }
                [mode @ ("buffer" | "buffer_mut"), parameter, length] => (
                    *parameter,
                    Passing::Buffer {
                        length: (*length).into(),
                        write: *mode == "buffer_mut",
                    },
                ),
                _ => {
                    return Err(syn::Error::new(
                        span,
                        "invalid Oxel annotation; use skip, rename NAME, MODE PARAMETER, or buffer[_mut] PARAMETER LENGTH",
                    ));
                }
            };
            let (name, passing) = parameter;
            if annotations
                .parameters
                .insert(name.into(), (passing, span))
                .is_some()
            {
                return Err(syn::Error::new(
                    span,
                    format!("duplicate Oxel annotation for parameter '{name}'"),
                ));
            }
        }
        Ok(annotations)
    }
}

struct NativeTypes<'rust> {
    definitions: HashMap<String, &'rust ItemStruct>,
    generated_names: HashSet<String>,
    generated_enums: HashSet<String>,
    bridge: Option<bridge::Adapters>,
    enums: HashMap<String, &'rust syn::ItemEnum>,
    aliases: HashMap<String, &'rust syn::ItemType>,
    used: HashSet<String>,
    pending: Vec<String>,
}

impl NativeTypes<'_> {
    fn by_value(&mut self, ty: &Type) -> syn::Result<String> {
        if let Some(name) = simple_type(ty) {
            if numeric(&name) {
                return Ok(match name.as_str() {
                    "isize" => "nint".into(),
                    "usize" => "nuint".into(),
                    _ => name,
                });
            }
            if self.definitions.contains_key(&name) {
                if self.used.insert(name.clone()) {
                    self.pending.push(name.clone());
                }
                return Ok(name);
            }
        }
        Err(syn::Error::new(
            ty.span(),
            "expected a fixed-width number or a #[repr(C)] struct from this Rust file",
        ))
    }

    fn parameter(
        &mut self,
        ty: &Type,
        annotation: Option<(Passing, RustSpan)>,
    ) -> syn::Result<(&'static str, String)> {
        let Some((passing, span)) = annotation else {
            if matches!(ty, Type::Ptr(_)) {
                return Err(syn::Error::new(
                    ty.span(),
                    "a Rust pointer parameter needs an explicit Oxel annotation",
                ));
            }
            return Ok(("", self.by_value(ty)?));
        };
        match (&passing, ty) {
            (Passing::Ref | Passing::Out, Type::Ptr(ptr)) if ptr.mutability.is_some() => {
                let prefix = if matches!(passing, Passing::Ref) {
                    "ref "
                } else {
                    "out "
                };
                Ok((prefix, self.by_value(&ptr.elem)?))
            }
            (Passing::Utf8 | Passing::Utf8Nullable, Type::Ptr(ptr))
                if ptr.const_token.is_some() && utf8_pointee(&ptr.elem) =>
            {
                let ty = if matches!(passing, Passing::Utf8) {
                    "string"
                } else {
                    "string?"
                };
                Ok(("utf8 ", ty.into()))
            }
            (Passing::Ref | Passing::Out, _) => Err(syn::Error::new(
                span,
                "oxel: ref and oxel: out require a *mut parameter",
            )),
            (Passing::Utf8 | Passing::Utf8Nullable, _) => Err(syn::Error::new(
                span,
                "oxel: utf8 and oxel: utf8_nullable require *const u8, *const core::ffi::c_char or *const std::ffi::c_char",
            )),
            (Passing::Address, Type::Ptr(ptr)) => self.address(ptr).map(|ty| ("", ty)),
            (Passing::Address, _) => Err(syn::Error::new(
                span,
                "oxel: address requires a raw pointer parameter",
            )),
            (Passing::Callback(retained), _) => self.callback(ty).map(|ty| {
                (
                    if *retained {
                        "callback_retained "
                    } else {
                        "callback "
                    },
                    ty,
                )
            }),
            (Passing::Buffer { .. }, _) => unreachable!("buffer requires the following parameter"),
        }
    }
}

fn simple_type(ty: &Type) -> Option<String> {
    let Type::Path(path) = ty else { return None };
    if path.qself.is_some() {
        return None;
    }
    path.path.get_ident().map(|ident| ident.unraw().to_string())
}

fn numeric(name: &str) -> bool {
    matches!(
        name,
        "i8" | "u8"
            | "i16"
            | "u16"
            | "i32"
            | "u32"
            | "i64"
            | "u64"
            | "f32"
            | "f64"
            | "isize"
            | "usize"
    )
}

fn check_primitive_name(ident: &syn::Ident) -> syn::Result<()> {
    let name = ident.unraw().to_string();
    if numeric(&name) {
        return Err(syn::Error::new(
            ident.span(),
            "a Rust ABI source file cannot shadow a fixed-width primitive type",
        ));
    }
    if name == "Option" {
        return Err(syn::Error::new(
            ident.span(),
            "a Rust ABI source file cannot shadow the standard Option type",
        ));
    }
    Ok(())
}

fn check_import(tree: &UseTree, parent: Option<&syn::Ident>) -> syn::Result<()> {
    match tree {
        UseTree::Path(path) => check_import(&path.tree, Some(&path.ident)),
        UseTree::Name(name) if name.ident == "self" => parent.map_or(Ok(()), check_primitive_name),
        UseTree::Name(name) => check_primitive_name(&name.ident),
        UseTree::Rename(rename) => check_primitive_name(&rename.rename),
        UseTree::Group(group) => group
            .items
            .iter()
            .try_for_each(|item| check_import(item, parent)),
        UseTree::Glob(glob) => Err(syn::Error::new(
            glob.span(),
            "use explicit imports in the Rust ABI source file so primitive types can be resolved",
        )),
    }
}

fn utf8_pointee(ty: &Type) -> bool {
    let Type::Path(path) = ty else { return false };
    if path.qself.is_some()
        || path
            .path
            .segments
            .iter()
            .any(|part| !part.arguments.is_empty())
    {
        return false;
    }
    let segments: Vec<_> = path
        .path
        .segments
        .iter()
        .map(|part| part.ident.to_string())
        .collect();
    match segments.as_slice() {
        [name] => name == "u8",
        [root, module, name] => {
            (root == "std" || root == "core") && module == "ffi" && name == "c_char"
        }
        _ => false,
    }
}

fn write_struct(name: &str, item: &ItemStruct, types: &mut NativeTypes<'_>) -> syn::Result<String> {
    check_attributes(&item.attrs, &["repr", "derive", "non_exhaustive"])?;
    check_name(name, item.ident.span())?;
    if !item.generics.params.is_empty() {
        return Err(syn::Error::new(
            item.generics.span(),
            "an Oxel ABI struct cannot be generic",
        ));
    }
    let mut c_repr = false;
    for attr in item
        .attrs
        .iter()
        .filter(|attr| attr.path().is_ident("repr"))
    {
        let repr: syn::Ident = attr.parse_args().map_err(|_| {
            syn::Error::new(
                attr.span(),
                "expected #[repr(C)] with default layout and alignment",
            )
        })?;
        if repr != "C" || c_repr {
            return Err(syn::Error::new(
                attr.span(),
                "expected #[repr(C)] with default layout and alignment",
            ));
        }
        c_repr = true;
    }
    if !c_repr {
        return Err(syn::Error::new(
            item.ident.span(),
            "ABI structs require #[repr(C)]",
        ));
    }
    let Fields::Named(fields) = &item.fields else {
        return Err(syn::Error::new(
            item.fields.span(),
            "ABI structs require named fields",
        ));
    };
    if fields.named.is_empty() {
        return Err(syn::Error::new(
            fields.span(),
            "ABI structs must be nonempty",
        ));
    }
    let mut declaration = format!("struct {name} {{\n");
    for field in &fields.named {
        check_attributes(&field.attrs, &[])?;
        let ident = field.ident.as_ref().expect("a named struct field");
        let name = ident.unraw().to_string();
        check_name(&name, ident.span())?;
        let ty = if let Type::Ptr(ptr) = &field.ty {
            types.address(ptr)?
        } else {
            types.by_value(&field.ty)?
        };
        writeln!(declaration, "    {name}: {ty},").unwrap();
    }
    declaration.push_str("}\n\n");
    Ok(declaration)
}

fn write_function(
    output: &mut String,
    function: &ItemFn,
    name: &str,
    symbol: &str,
    library: &str,
    mut annotations: Annotations,
    types: &mut NativeTypes<'_>,
) -> syn::Result<()> {
    check_attributes(
        &function.attrs,
        &[
            "no_mangle",
            "export_name",
            "unsafe",
            "inline",
            "cold",
            "must_use",
        ],
    )?;
    let sig = &function.sig;
    let c_abi = sig
        .abi
        .as_ref()
        .is_some_and(|abi| abi.name.as_ref().is_none_or(|name| name.value() == "C"));
    if annotations.bridge && types.bridge.is_none() {
        return Err(syn::Error::new(
            sig.span(),
            "oxel: bridge requires --rust-output",
        ));
    }
    if !matches!(function.vis, Visibility::Public(_))
        || !(c_abi || annotations.bridge && sig.abi.is_none())
        || sig.asyncness.is_some()
        || !sig.generics.params.is_empty()
        || sig.variadic.is_some()
    {
        return Err(syn::Error::new(
            sig.span(),
            "binding exports require a public nongeneric, nonvariadic extern \"C\" function",
        ));
    }
    if annotations.bridge
        || types.bridge.is_some() && bridge::requires_adapter(sig, types, &annotations)
    {
        return bridge::write_function(
            output,
            function,
            (name, symbol),
            library,
            annotations,
            types,
        );
    }
    if let ReturnType::Type(_, ty) = &sig.output
        && let Some(enum_name) = simple_type(ty)
        && let Some(item) = types.enums.get(&enum_name).copied()
    {
        return write_tagged_function(
            output,
            function,
            (name, symbol),
            library,
            annotations,
            types,
            item,
        );
    }
    write!(output, "extern \"C\" fn {name}(").unwrap();
    let mut inputs = sig.inputs.iter();
    let mut separator = "";
    while let Some(input) = inputs.next() {
        let (parameter_name, ty) = named_parameter(input)?;
        check_name(&parameter_name, input.span())?;
        let annotation = annotations.parameters.remove(&parameter_name);
        let retained = matches!(annotation, Some((Passing::Callback(true), _)));
        let (passing, ty) = if let Some((Passing::Buffer { length, write }, span)) = annotation {
            let length_input = inputs.next().ok_or_else(|| {
                syn::Error::new(span, "a buffer length must immediately follow its pointer")
            })?;
            let (length_name, length_ty) = named_parameter(length_input)?;
            if length_name != length || annotations.parameters.contains_key(&length) {
                return Err(syn::Error::new(
                    span,
                    "the named, unannotated buffer length must immediately follow its pointer",
                ));
            }
            types.buffer(ty, length_ty, write, span)?
        } else {
            types.parameter(ty, annotation)?
        };
        write!(output, "{separator}{passing}{parameter_name}: {ty}").unwrap();
        if retained {
            let root = format!("{parameter_name}_root");
            for raw in &sig.inputs {
                if named_parameter(raw)?.0 == root {
                    return Err(syn::Error::new(
                        raw.span(),
                        format!("parameter '{root}' conflicts with the generated callback root"),
                    ));
                }
            }
            write!(output, ", callback_root {root}: object?").unwrap();
        }
        separator = ", ";
    }
    if let Some((name, (_, span))) = annotations
        .parameters
        .iter()
        .min_by_key(|(_, (_, span))| span.byte_range().start)
    {
        return Err(syn::Error::new(
            *span,
            format!("no ABI parameter named '{name}'"),
        ));
    }
    output.push(')');
    if let ReturnType::Type(_, ty) = &sig.output
        && !matches!(ty.as_ref(), Type::Tuple(tuple) if tuple.elems.is_empty())
    {
        write!(output, " -> {}", types.by_value(ty)?).unwrap();
    }
    write!(output, " = {library}").unwrap();
    if name != symbol {
        write!(output, " as {}", string_literal(symbol)).unwrap();
    }
    output.push_str(";\n");
    Ok(())
}

fn write_tagged_function(
    output: &mut String,
    function: &ItemFn,
    (name, symbol): (&str, &str),
    library: &str,
    annotations: Annotations,
    types: &mut NativeTypes<'_>,
    item: &syn::ItemEnum,
) -> syn::Result<()> {
    check_attributes(&item.attrs, &["repr", "derive"])?;
    let reprs = item
        .attrs
        .iter()
        .filter(|attr| attr.path().is_ident("repr"))
        .map(|attr| {
            attr.parse_args_with(
                syn::punctuated::Punctuated::<syn::Ident, syn::Token![,]>::parse_terminated,
            )
        })
        .collect::<syn::Result<Vec<_>>>()?;
    let reprs: Vec<_> = reprs.iter().flatten().collect();
    let invalid = || {
        syn::Error::new(
            item.span(),
            "a tagged return requires a nongeneric #[repr(C, u32)] enum with implicit tags and matching payload layouts",
        )
    };
    if !item.generics.params.is_empty()
        || reprs.len() != 2
        || !reprs.iter().any(|ident| *ident == "C")
        || !reprs.iter().any(|ident| *ident == "u32")
        || item.variants.is_empty()
    {
        return Err(invalid());
    }
    let mut variants = Vec::new();
    for variant in &item.variants {
        check_attributes(&variant.attrs, &[])?;
        if variant.discriminant.is_some() {
            return Err(invalid());
        }
        let name = variant.ident.unraw().to_string();
        check_name(&name, variant.ident.span())?;
        let mut fields = Vec::new();
        for field in &variant.fields {
            check_attributes(&field.attrs, &[])?;
            fields.push(types.by_value(&field.ty)?);
        }
        variants.push((name, fields));
    }
    let result = matches!(variants.as_slice(), [(ok, a), (err, b)]
        if ok == "Ok" && err == "Err" && a.len() == 1 && b.len() == 1);
    let integer_pair = result
        && variants
            .iter()
            .all(|(_, fields)| matches!(fields[0].as_str(), "i32" | "u32"));
    let payload = variants
        .iter()
        .find_map(|(_, fields)| (!fields.is_empty()).then_some(fields))
        .ok_or_else(invalid)?;
    if !integer_pair
        && variants
            .iter()
            .any(|(_, fields)| !fields.is_empty() && fields != payload)
    {
        return Err(invalid());
    }
    if !annotations.parameters.is_empty() {
        return Err(syn::Error::new(
            function.sig.span(),
            "tagged return wrappers currently take only unannotated by-value parameters",
        ));
    }
    let raw = format!("__oxel_native_{name}");
    let wire = format!("__oxel_tagged_{name}");
    let body = format!("__oxel_payload_{name}");
    for generated in [&raw, &wire, &body] {
        if types.definitions.contains_key(generated)
            || types.enums.contains_key(generated)
            || !types.generated_names.insert(generated.clone())
        {
            return Err(syn::Error::new(
                function.sig.span(),
                format!("'{generated}' conflicts with a generated native enum binding"),
            ));
        }
    }
    let mut parameters = Vec::new();
    let mut arguments = Vec::new();
    for input in &function.sig.inputs {
        let (name, ty) = named_parameter(input)?;
        check_name(&name, input.span())?;
        parameters.push(format!("{name}: {}", types.by_value(ty)?));
        arguments.push(name);
    }
    let parameters = parameters.join(", ");
    let arguments = arguments.join(", ");
    let symbol = string_literal(symbol);
    let enum_name = item.ident.unraw().to_string();
    check_name(&enum_name, item.ident.span())?;
    let public_type = if result {
        format!("Result<{}, {}>", variants[0].1[0], variants[1].1[0])
    } else {
        if types.generated_enums.insert(enum_name.clone()) {
            writeln!(output, "enum {enum_name} {{").unwrap();
            for (variant, fields) in &variants {
                if fields.is_empty() {
                    writeln!(output, "    {variant},").unwrap();
                } else {
                    writeln!(output, "    {variant}({}),", fields.join(", ")).unwrap();
                }
            }
            writeln!(output, "}}").unwrap();
        }
        enum_name.clone()
    };
    // Keep the payload in its own struct so its alignment is applied after
    // the tag, including when its first field has a smaller alignment.
    let carrier = if integer_pair {
        "u32".to_owned()
    } else {
        writeln!(output, "struct {body} {{").unwrap();
        for (index, ty) in payload.iter().enumerate() {
            writeln!(output, "    field_{index}: {ty},").unwrap();
        }
        writeln!(output, "}}").unwrap();
        body
    };
    writeln!(output, "struct {wire} {{ tag: u32, payload: {carrier} }}").unwrap();
    writeln!(
        output,
        r#"extern "C" fn {raw}({parameters}) -> {wire} = {library} as {symbol};"#
    )
    .unwrap();
    writeln!(output, "fn {name}({parameters}) -> {public_type} {{").unwrap();
    writeln!(output, "    let __oxel_value = {raw}({arguments});").unwrap();
    writeln!(output, "    assert(__oxel_value.tag < {});", variants.len()).unwrap();
    let constructor_type = if result { "Result" } else { &enum_name };
    writeln!(output, "    match __oxel_value.tag {{").unwrap();
    for (tag, (variant, fields)) in variants.iter().enumerate() {
        let pattern = if tag + 1 == variants.len() {
            "_".to_owned()
        } else {
            tag.to_string()
        };
        write!(output, "        {pattern} => {constructor_type}.{variant}").unwrap();
        if !fields.is_empty() {
            let values = if integer_pair {
                // Oxel's numeric casts are checked. Decode the signed payload
                // without performing an out-of-range unsigned-to-signed cast.
                if fields[0] == "i32" {
                    "if __oxel_value.payload <= 2147483647 { __oxel_value.payload as i32 } else { ((__oxel_value.payload as i64) - (4294967296 as i64)) as i32 }".to_owned()
                } else {
                    "__oxel_value.payload".to_owned()
                }
            } else {
                (0..fields.len())
                    .map(|index| format!("__oxel_value.payload.field_{index}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            write!(output, "({values})").unwrap();
        }
        writeln!(output, ",").unwrap();
    }
    writeln!(output, "    }}").unwrap();
    writeln!(output, "}}\n").unwrap();
    Ok(())
}

fn named_parameter(input: &FnArg) -> syn::Result<(String, &Type)> {
    if let FnArg::Typed(parameter) = input {
        check_attributes(&parameter.attrs, &[])?;
        if let Pat::Ident(name) = parameter.pat.as_ref()
            && name.by_ref.is_none()
            && name.subpat.is_none()
        {
            return Ok((name.ident.unraw().to_string(), &parameter.ty));
        }
    }
    Err(syn::Error::new(
        input.span(),
        "expected a named ABI parameter",
    ))
}

fn reject_conditional(attrs: &[Attribute]) -> syn::Result<()> {
    for attr in attrs {
        if attr.path().is_ident("cfg") || attr.path().is_ident("cfg_attr") {
            return Err(syn::Error::new(
                attr.span(),
                "conditional Rust ABI declarations are unsupported; supply a target-specific ABI source file",
            ));
        }
    }
    Ok(())
}

fn check_attributes(attrs: &[Attribute], allowed: &[&str]) -> syn::Result<()> {
    reject_conditional(attrs)?;
    for attr in attrs {
        let path = attr.path();
        if [
            "doc",
            "allow",
            "warn",
            "deny",
            "forbid",
            "expect",
            "deprecated",
        ]
        .iter()
        .chain(allowed)
        .any(|name| path.is_ident(name))
        {
            continue;
        }
        return Err(syn::Error::new(
            attr.span(),
            "unsupported attribute on a Rust ABI declaration",
        ));
    }
    Ok(())
}

fn check_name(name: &str, span: RustSpan) -> syn::Result<()> {
    if !oxel::valid_identifier(name) || name == "_" {
        return Err(syn::Error::new(
            span,
            format!("'{name}' is not a usable Oxel binding identifier"),
        ));
    }
    Ok(())
}

fn string_literal(value: &str) -> String {
    let escaped = value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t");
    format!("\"{escaped}\"")
}
