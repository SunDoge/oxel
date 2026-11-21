//! Generate field-by-field adapters for Rust structs and fixed arrays.

use super::*;

pub(super) fn get_array(
    output: &mut String,
    types: &mut NativeTypes<'_>,
    array: &syn::TypeArray,
) -> syn::Result<Value> {
    let length = match &array.len {
        Expr::Lit(ExprLit {
            lit: Lit::Int(literal),
            ..
        }) => literal.base10_parse::<usize>()?,
        _ => {
            return Err(syn::Error::new(
                array.len.span(),
                "Rust array adapters require a literal length",
            ));
        }
    };
    // Expanding an inline array emits one C field and a conversion per
    // element. Large buffers already have the pointer-and-length ABI.
    if length > 256 {
        return Err(syn::Error::new(
            array.len.span(),
            "inline Rust arrays support up to 256 elements; use a native buffer for larger data",
        ));
    }
    let element = resolve_value(output, types, &array.elem)?;
    let uses_arena = length != 0 && element.uses_arena();
    let oxel_arena = owned::parameter(uses_arena, false);
    let rust_arena = owned::parameter(uses_arena, true);
    let rust = format!("[{}; {length}]", element.rust);
    let name = format!("array_{}", blake3::hash(rust.as_bytes()).to_hex());
    let key = format!("[{rust}]");
    if let Some(value) = types
        .bridge
        .as_ref()
        .expect("adapter mode")
        .values
        .get(&key)
    {
        return Ok(value.clone());
    }
    let wire = format!("__oxel_wire_{name}");
    let encode = format!("__oxel_encode_{name}");
    let decode = format!("__oxel_decode_{name}");
    for generated in [&wire, &encode, &decode, &format!("__oxel_zero_{name}")] {
        reserve(types, generated, array.span())?;
    }
    let public = format!("{}[]", element.public);
    let fields: Vec<_> = (0..length).map(|index| format!("field_{index}")).collect();
    let (oxel_fields, rust_fields, zero) = if fields.is_empty() {
        (
            "padding: u8,".into(),
            "padding: u8,".into(),
            format!("{wire} {{ padding: 0 }}"),
        )
    } else {
        let oxel_fields = fields
            .iter()
            .map(|field| format!("{field}: {},", element.wire))
            .collect::<Vec<_>>()
            .join(" ");
        let rust_fields = fields
            .iter()
            .map(|field| format!("{field}: {},", element.rust_wire))
            .collect::<Vec<_>>()
            .join(" ");
        let zero = fields
            .iter()
            .map(|field| format!("{field}: {}", element.zero))
            .collect::<Vec<_>>()
            .join(", ");
        (oxel_fields, rust_fields, format!("{wire} {{ {zero} }}"))
    };
    let oxel_encoded = if fields.is_empty() {
        "padding: 0".to_owned()
    } else {
        fields
            .iter()
            .enumerate()
            .map(|(index, field)| {
                format!(
                    "{field}: {}",
                    element.oxel_encode(&format!("value[{index}]"))
                )
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let oxel_decoded = fields
        .iter()
        .map(|field| element.oxel_decode(&format!("value.{field}")))
        .collect::<Vec<_>>()
        .join(", ");
    writeln!(output, "struct {wire} {{ {oxel_fields} }}\nfn {encode}(value: {public}{oxel_arena}) -> {wire} {{\n    assert(value.Length == {length});\n    {wire} {{ {oxel_encoded} }}\n}}\nfn {decode}(value: {wire}{oxel_arena}) -> {public} {{ [{oxel_decoded}] }}").unwrap();

    let rust_encoded = if fields.is_empty() {
        "padding: 0".to_owned()
    } else {
        fields
            .iter()
            .map(|field| format!("{field}: {}", element.rust_encode(field)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let rust_decoded = fields
        .iter()
        .map(|field| element.rust_decode(&format!("self.{field}")))
        .collect::<Vec<_>>()
        .join(", ");
    let bindings = fields.join(", ");
    let bridge = types.bridge.as_mut().expect("adapter mode");
    writeln!(bridge.rust, "    #[repr(C)]\n    pub struct {wire} {{ {rust_fields} }}\n    #[allow(dead_code)]\n    impl {wire} {{\n        fn encode(value: {rust}{rust_arena}) -> Self {{\n            let [{bindings}] = value;\n            Self {{ {rust_encoded} }}\n        }}\n        fn decode(self{rust_arena}) -> {rust} {{ [{rust_decoded}] }}\n    }}").unwrap();
    let zero = emit_zero(output, &name, &wire, &zero);
    let value = Value::aggregate(&name, public, rust, zero, uses_arena);
    bridge.values.insert(key, value.clone());
    Ok(value)
}

pub(super) fn get_record(
    output: &mut String,
    types: &mut NativeTypes<'_>,
    item: &ItemStruct,
    (rust, constructor): (&str, &str),
) -> syn::Result<Value> {
    let name = item.ident.unraw().to_string();
    if let Some(shape) = types
        .bridge
        .as_ref()
        .expect("adapter mode")
        .values
        .get(rust)
    {
        return Ok(shape.clone());
    }
    check_name(&name, item.ident.span())?;
    check_attributes(&item.attrs, &["repr", "derive", "non_exhaustive"])?;
    if !item.generics.params.is_empty() {
        return Err(syn::Error::new(
            item.generics.span(),
            "Rust struct adapters require a nongeneric type",
        ));
    }
    let wire = format!("__oxel_wire_{name}");
    let encode = format!("__oxel_encode_{name}");
    let decode = format!("__oxel_decode_{name}");
    for generated in [&wire, &encode, &decode, &format!("__oxel_zero_{name}")] {
        reserve(types, generated, item.ident.span())?;
    }
    let mut fields = Vec::new();
    for (index, field) in item.fields.iter().enumerate() {
        check_attributes(&field.attrs, &[])?;
        let oxel_field = field.ident.as_ref().map_or_else(
            || format!("field_{index}"),
            |ident| ident.unraw().to_string(),
        );
        check_name(&oxel_field, field.span())?;
        let rust_field = field
            .ident
            .as_ref()
            .map_or_else(|| index.to_string(), ToString::to_string);
        fields.push((
            oxel_field,
            rust_field,
            resolve_value(output, types, &field.ty)?,
        ));
    }
    let uses_arena = fields.iter().any(|(_, _, value)| value.uses_arena());
    let oxel_arena = owned::parameter(uses_arena, false);
    let rust_arena = owned::parameter(uses_arena, true);
    writeln!(output, "struct {name} {{").unwrap();
    for (field, _, value) in &fields {
        writeln!(output, "    {field}: {},", value.public).unwrap();
    }
    writeln!(output, "}}\nstruct {wire} {{").unwrap();
    if fields.is_empty() {
        writeln!(output, "    padding: u8,").unwrap();
    }
    for (field, _, value) in &fields {
        writeln!(output, "    {field}: {},", value.wire).unwrap();
    }
    writeln!(
        output,
        "}}\nfn {encode}(value: {name}{oxel_arena}) -> {wire} {{\n    {wire} {{"
    )
    .unwrap();
    if fields.is_empty() {
        writeln!(output, "        padding: 0,").unwrap();
    }
    for (field, _, value) in &fields {
        writeln!(
            output,
            "        {field}: {},",
            value.oxel_encode(&format!("value.{field}"))
        )
        .unwrap();
    }
    writeln!(
        output,
        "    }}\n}}\nfn {decode}(value: {wire}{oxel_arena}) -> {name} {{\n    {name} {{"
    )
    .unwrap();
    for (field, _, value) in &fields {
        writeln!(
            output,
            "        {field}: {},",
            value.oxel_decode(&format!("value.{field}"))
        )
        .unwrap();
    }
    writeln!(output, "    }}\n}}").unwrap();

    let bridge = types.bridge.as_mut().expect("adapter mode");
    let out = &mut bridge.rust;
    writeln!(out, "    #[repr(C)]\n    pub struct {wire} {{").unwrap();
    if fields.is_empty() {
        writeln!(out, "        padding: u8,").unwrap();
    }
    for (field, _, value) in &fields {
        writeln!(out, "        {field}: {},", value.rust_wire).unwrap();
    }
    let rust_arg = if fields.is_empty() { "_value" } else { "value" };
    writeln!(out, "    }}\n    #[allow(dead_code)]\n    impl {wire} {{\n        fn encode({rust_arg}: {rust}{rust_arena}) -> Self {{\n            Self {{").unwrap();
    if fields.is_empty() {
        writeln!(out, "                padding: 0,").unwrap();
    }
    for (field, rust_field, value) in &fields {
        writeln!(
            out,
            "                {field}: {},",
            value.rust_encode(&format!("value.{rust_field}"))
        )
        .unwrap();
    }
    writeln!(
        out,
        "            }}\n        }}\n        fn decode(self{rust_arena}) -> {rust} {{"
    )
    .unwrap();
    let decoded = fields
        .iter()
        .map(|(field, _, value)| value.rust_decode(&format!("self.{field}")));
    match &item.fields {
        Fields::Unit => writeln!(out, "            {constructor}").unwrap(),
        Fields::Unnamed(_) => writeln!(
            out,
            "            {constructor}({})",
            decoded.collect::<Vec<_>>().join(", ")
        )
        .unwrap(),
        Fields::Named(_) => {
            writeln!(out, "            {constructor} {{").unwrap();
            for ((_, rust_field, _), value) in fields.iter().zip(decoded) {
                writeln!(out, "                {rust_field}: {value},").unwrap();
            }
            writeln!(out, "            }}").unwrap();
        }
    }
    writeln!(out, "        }}\n    }}").unwrap();
    let entries: Vec<_> = fields
        .iter()
        .map(|(field, _, value)| format!("{field}: {}", value.zero))
        .collect();
    let zero = if entries.is_empty() {
        format!("{wire} {{ padding: 0 }}")
    } else {
        format!("{wire} {{ {} }}", entries.join(", "))
    };
    let zero = emit_zero(output, &name, &wire, &zero);
    let value = Value::aggregate(&name, name.clone(), rust.to_owned(), zero, uses_arena);
    bridge.values.insert(rust.to_owned(), value.clone());
    Ok(value)
}
