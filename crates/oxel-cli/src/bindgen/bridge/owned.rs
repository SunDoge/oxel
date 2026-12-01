//! Per-call storage for ownership-bearing adapter values.

use super::*;

pub(super) const NAME: &str = "__oxel_arena";
pub(super) const SCOPE: &str = "__oxel_scope";

pub(super) fn parameter(arena: bool, rust: bool) -> &'static str {
    match (arena, rust) {
        (true, true) => ", __oxel_arena: &mut __OxArena",
        (true, false) => ", __oxel_arena: nint",
        (false, _) => "",
    }
}

pub(super) fn argument(arena: bool) -> &'static str {
    if arena { ", __oxel_arena" } else { "" }
}

pub(super) enum StandardType<'a> {
    String,
    Vec(&'a Type),
}

pub(super) fn standard_type<'a>(ty: &'a Type, types: &NativeTypes<'_>) -> Option<StandardType<'a>> {
    let Type::Path(ty) = ty else { return None };
    if ty.qself.is_some() {
        return None;
    }
    let segments: Vec<_> = ty.path.segments.iter().collect();
    let tail = segments.last()?;
    let name = tail.ident.to_string();
    let module = match name.as_str() {
        "String" => "string",
        "Vec" => "vec",
        _ => return None,
    };
    match segments.as_slice() {
        [_] if ty.path.leading_colon.is_none()
            && !types.definitions.contains_key(&name)
            && !types.enums.contains_key(&name)
            && !types.aliases.contains_key(&name) => {}
        [root, group, _]
            if (root.ident == "std" || root.ident == "alloc")
                && group.ident == module
                && root.arguments.is_empty()
                && group.arguments.is_empty() => {}
        _ => return None,
    }
    if name == "String" && tail.arguments.is_empty() {
        return Some(StandardType::String);
    }
    if name == "Vec"
        && let syn::PathArguments::AngleBracketed(args) = &tail.arguments
        && let [syn::GenericArgument::Type(element)] =
            args.args.iter().collect::<Vec<_>>().as_slice()
    {
        return Some(StandardType::Vec(element));
    }
    None
}

pub(super) fn value(string: bool) -> Value {
    let (public, rust) = if string {
        ("string", "::std::string::String")
    } else {
        ("u8[]", "::std::vec::Vec<u8>")
    };
    Value {
        public: public.into(),
        rust: rust.into(),
        wire: "__oxel_blob".into(),
        rust_wire: "__OxBlob".into(),
        zero: "__oxel_blob { slot: 0, length: 0 }".into(),
        conversion: Conversion::Bytes { string },
    }
}

pub(super) fn ensure(
    output: &mut String,
    types: &mut NativeTypes<'_>,
    span: RustSpan,
) -> syn::Result<()> {
    if types.bridge.as_ref().expect("adapter mode").owns_values {
        return Ok(());
    }
    for name in [
        "__oxel_blob",
        "__oxel_call_scope",
        "__oxel_arena_new",
        "__oxel_arena_drop",
        "__oxel_store_bytes",
        "__oxel_copy_bytes",
        "__oxel_load_bytes",
        "__oxel_store_string",
        "__oxel_load_string",
    ] {
        reserve(types, name, span)?;
    }
    let adapters = types.bridge.as_mut().expect("adapter mode");
    adapters.owns_values = true;
    let library = &adapters.library;
    let new = adapters.symbol("runtime arena new");
    let drop = adapters.symbol("runtime arena drop");
    let store = adapters.symbol("runtime arena store");
    let copy = adapters.symbol("runtime arena copy");
    writeln!(output, r#"
struct __oxel_blob {{ slot: u64, length: u64 }}
struct __oxel_call_scope {{ handle: nint }}
extern "C" fn __oxel_arena_new() -> nint = {library} as "{new}";
extern "C" fn __oxel_arena_drop(handle: nint) = {library} as "{drop}";
extern "C" fn __oxel_store_bytes(handle: nint, buffer bytes: u8[]) -> __oxel_blob = {library} as "{store}";
extern "C" fn __oxel_copy_bytes(handle: nint, value: __oxel_blob, buffer_mut bytes: u8[]) = {library} as "{copy}";

impl System.IDisposable for __oxel_call_scope {{
    fn Dispose(self: __oxel_call_scope) {{
        __oxel_arena_drop(self.handle);
    }}
}}

fn __oxel_load_bytes(handle: nint, value: __oxel_blob) -> u8[] {{
    let bytes = new u8[value.length as i32];
    __oxel_copy_bytes(handle, value, bytes);
    bytes
}}

fn __oxel_store_string(handle: nint, value: string) -> __oxel_blob {{
    let utf8 = new System.Text.UTF8Encoding(false, true);
    __oxel_store_bytes(handle, utf8.GetBytes(value))
}}

fn __oxel_load_string(handle: nint, value: __oxel_blob) -> string {{
    let utf8 = new System.Text.UTF8Encoding(false, true);
    utf8.GetString(__oxel_load_bytes(handle, value))
}}
"#).unwrap();
    writeln!(adapters.rust, r#"
    #[repr(C)]
    pub struct __OxBlob {{ slot: u64, length: u64 }}

    pub struct __OxArena {{
        entries: ::std::vec::Vec<Option<::std::boxed::Box<dyn ::std::any::Any>>>,
    }}

    impl __OxArena {{
        fn store<T: 'static>(&mut self, value: T, length: usize) -> __OxBlob {{
            let slot = self.entries.len() as u64;
            self.entries.push(Some(::std::boxed::Box::new(value)));
            __OxBlob {{ slot, length: length as u64 }}
        }}

        fn entry(blob: &__OxBlob) -> usize {{
            usize::try_from(blob.slot).unwrap_or_else(|_| ::std::process::abort())
        }}

        fn take<T: 'static>(&mut self, blob: &__OxBlob) -> T {{
            let entry = self.entries.get_mut(Self::entry(blob))
                .and_then(Option::take).unwrap_or_else(|| ::std::process::abort());
            *entry.downcast::<T>().unwrap_or_else(|_| ::std::process::abort())
        }}

        fn store_bytes(&mut self, bytes: ::std::vec::Vec<u8>) -> __OxBlob {{
            let length = bytes.len();
            self.store(bytes, length)
        }}

        fn take_bytes(&mut self, blob: __OxBlob) -> ::std::vec::Vec<u8> {{
            let bytes: ::std::vec::Vec<u8> = self.take(&blob);
            if bytes.len() as u64 != blob.length {{ ::std::process::abort(); }}
            bytes
        }}

        fn copy(&self, blob: __OxBlob, destination: &mut [u8]) {{
            let bytes = self.entries.get(Self::entry(&blob))
                .and_then(Option::as_deref)
                .and_then(|entry| entry.downcast_ref::<::std::vec::Vec<u8>>())
                .unwrap_or_else(|| ::std::process::abort());
            if bytes.len() as u64 != blob.length || bytes.len() != destination.len() {{
                ::std::process::abort();
            }}
            destination.copy_from_slice(bytes);
        }}
    }}

    #[unsafe(no_mangle)]
    pub extern "C" fn {new}() -> *mut __OxArena {{
        ::std::boxed::Box::into_raw(::std::boxed::Box::new(__OxArena {{ entries: ::std::vec::Vec::new() }}))
    }}

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn {drop}(arena: *mut __OxArena) {{
        drop(unsafe {{ ::std::boxed::Box::from_raw(arena) }});
    }}

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn {store}(arena: *mut __OxArena, data: *const u8, length: usize) -> __OxBlob {{
        let bytes = if length == 0 {{ ::std::vec::Vec::new() }} else {{
            unsafe {{ ::core::slice::from_raw_parts(data, length) }}.to_vec()
        }};
        unsafe {{ &mut *arena }}.store_bytes(bytes)
    }}

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn {copy}(arena: *const __OxArena, blob: __OxBlob, data: *mut u8, length: usize) {{
        let destination = if length == 0 {{ &mut [] }} else {{
            unsafe {{ ::core::slice::from_raw_parts_mut(data, length) }}
        }};
        unsafe {{ &*arena }}.copy(blob, destination);
    }}
"#).unwrap();
    Ok(())
}

pub(super) fn vector(
    output: &mut String,
    types: &mut NativeTypes<'_>,
    element: &Type,
    span: RustSpan,
) -> syn::Result<Value> {
    let element = resolve_value(output, types, element)?;
    if element.rust == "u8" {
        return Ok(value(false));
    }
    let rust = format!("::std::vec::Vec<{}>", element.rust);
    if let Some(value) = types
        .bridge
        .as_ref()
        .expect("adapter mode")
        .values
        .get(&rust)
    {
        return Ok(value.clone());
    }
    ensure(output, types, span)?;
    let suffix = blake3::hash(rust.as_bytes()).to_hex();
    let name = format!("vec_{suffix}");
    let wire = format!("__oxel_wire_{name}");
    let encode = format!("__oxel_encode_{name}");
    let decode = format!("__oxel_decode_{name}");
    if element.rust == "f32" {
        let store = "__oxel_store_f32";
        let copy = "__oxel_copy_f32";
        for ident in [&wire[..], &encode, &decode, store, copy] {
            reserve(types, ident, span)?;
        }
        let adapters = types.bridge.as_mut().expect("adapter mode");
        let library = &adapters.library;
        let store_symbol = adapters.symbol(store);
        let copy_symbol = adapters.symbol(copy);
        writeln!(output, r#"
struct {wire} {{ blob: __oxel_blob }}
extern "C" fn {store}(handle: nint, buffer data: f32[]) -> __oxel_blob = {library} as "{store_symbol}";
extern "C" fn {copy}(handle: nint, blob: __oxel_blob, buffer_mut data: f32[]) = {library} as "{copy_symbol}";

fn {encode}(value: f32[], arena: nint) -> {wire} {{
    {wire} {{ blob: {store}(arena, value) }}
}}
fn {decode}(value: {wire}, arena: nint) -> f32[] {{
    let data = new f32[value.blob.length as i32];
    {copy}(arena, value.blob, data);
    data
}}
"#).unwrap();
        writeln!(adapters.rust, r#"
    #[repr(C)]
    pub struct {wire} {{ blob: __OxBlob }}
    #[allow(dead_code)]
    impl {wire} {{
        fn encode(data: ::std::vec::Vec<f32>, arena: &mut __OxArena) -> Self {{
            let len = data.len();
            Self {{ blob: arena.store(data, len) }}
        }}
        fn decode(self, arena: &mut __OxArena) -> ::std::vec::Vec<f32> {{
            let data: ::std::vec::Vec<f32> = arena.take(&self.blob);
            if data.len() as u64 != self.blob.length {{ ::std::process::abort(); }}
            data
        }}
    }}
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn {store_symbol}(arena: *mut __OxArena, src: *const f32, len: usize) -> __OxBlob {{
        let data = if len == 0 {{ ::std::vec::Vec::new() }} else {{
            unsafe {{ ::core::slice::from_raw_parts(src, len) }}.to_vec()
        }};
        {wire}::encode(data, unsafe {{ &mut *arena }}).blob
    }}
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn {copy_symbol}(arena: *mut __OxArena, blob: __OxBlob, dst: *mut f32, len: usize) {{
        let data = ({wire} {{ blob }}).decode(unsafe {{ &mut *arena }});
        if data.len() != len {{ ::std::process::abort(); }}
        if len > 0 {{ unsafe {{ ::core::ptr::copy_nonoverlapping(data.as_ptr(), dst, len) }}; }}
    }}
"#).unwrap();
        let zero = format!("{wire} {{ blob: __oxel_blob {{ slot: 0, length: 0 }} }}");
        let value = Value::aggregate(&name, "f32[]".into(), rust.clone(), zero, true);
        adapters.values.insert(rust, value.clone());
        return Ok(value);
    }
    let make = format!("__oxel_vector_new_{suffix}");
    let set = format!("__oxel_vector_set_{suffix}");
    let take = format!("__oxel_vector_take_{suffix}");
    for name in [&wire, &encode, &decode, &make, &set, &take] {
        reserve(types, name, span)?;
    }
    let adapters = types.bridge.as_mut().expect("adapter mode");
    let new_symbol = adapters.symbol(&make);
    let set_symbol = adapters.symbol(&set);
    let take_symbol = adapters.symbol(&take);
    let library = &adapters.library;
    let item = &element.public;
    let item_wire = &element.wire;
    let rust_wire = &element.rust_wire;
    let public = format!("{item}[]");
    let oxel_encode = element.oxel_encode("value[index]");
    let oxel_decode =
        element.oxel_decode(&format!("{take}(__oxel_arena, value.blob, index as u64)"));
    writeln!(output, r#"
struct {wire} {{ blob: __oxel_blob }}
extern "C" fn {make}(handle: nint, length: u64) -> __oxel_blob = {library} as "{new_symbol}";
extern "C" fn {set}(handle: nint, blob: __oxel_blob, index: u64, value: {item_wire}) = {library} as "{set_symbol}";
extern "C" fn {take}(handle: nint, blob: __oxel_blob, index: u64) -> {item_wire} = {library} as "{take_symbol}";

fn {encode}(value: {public}, __oxel_arena: nint) -> {wire} {{
    let blob = {make}(__oxel_arena, value.Length as u64);
    let mut index = 0;
    while index < value.Length {{
        {set}(__oxel_arena, blob, index as u64, {oxel_encode});
        index += 1;
    }}
    {wire} {{ blob: blob }}
}}

fn {decode}(value: {wire}, __oxel_arena: nint) -> {public} {{
    let length = value.blob.length as i32;
    let result = new System.Collections.Generic.List<{item}>(length);
    let mut index = 0;
    while index < length {{
        result.Add({oxel_decode});
        index += 1;
    }}
    result.ToArray()
}}
"#).unwrap();
    let rust_encode = element.rust_encode("item");
    let rust_decode = element.rust_decode("item");
    writeln!(adapters.rust, r#"
    #[repr(C)]
    pub struct {wire} {{ blob: __OxBlob }}

    #[allow(dead_code)]
    impl {wire} {{
        fn encode(value: {rust}, __oxel_arena: &mut __OxArena) -> Self {{
            let length = value.len();
            let items: ::std::vec::Vec<Option<{rust_wire}>> =
                value.into_iter().map(|item| Some({rust_encode})).collect();
            Self {{ blob: __oxel_arena.store(items, length) }}
        }}

        fn decode(self, __oxel_arena: &mut __OxArena) -> {rust} {{
            let items: ::std::vec::Vec<Option<{rust_wire}>> = __oxel_arena.take(&self.blob);
            if items.len() as u64 != self.blob.length {{ ::std::process::abort(); }}
            items.into_iter().map(|item| {{
                let item = item.unwrap_or_else(|| ::std::process::abort());
                {rust_decode}
            }}).collect()
        }}

        fn slot(arena: &mut __OxArena, blob: __OxBlob, index: u64) -> &mut Option<{rust_wire}> {{
            let items = arena.entries.get_mut(__OxArena::entry(&blob))
                .and_then(Option::as_deref_mut)
                .and_then(|entry| entry.downcast_mut::<::std::vec::Vec<Option<{rust_wire}>>>())
                .unwrap_or_else(|| ::std::process::abort());
            if items.len() as u64 != blob.length {{ ::std::process::abort(); }}
            let index = usize::try_from(index).unwrap_or_else(|_| ::std::process::abort());
            items.get_mut(index).unwrap_or_else(|| ::std::process::abort())
        }}
    }}

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn {new_symbol}(arena: *mut __OxArena, length: u64) -> __OxBlob {{
        let length = usize::try_from(length).unwrap_or_else(|_| ::std::process::abort());
        let mut items = ::std::vec::Vec::<Option<{rust_wire}>>::new();
        items.resize_with(length, || None);
        unsafe {{ &mut *arena }}.store(items, length)
    }}

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn {set_symbol}(arena: *mut __OxArena, blob: __OxBlob, index: u64, value: {rust_wire}) {{
        *{wire}::slot(unsafe {{ &mut *arena }}, blob, index) = Some(value);
    }}

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn {take_symbol}(arena: *mut __OxArena, blob: __OxBlob, index: u64) -> {rust_wire} {{
        {wire}::slot(unsafe {{ &mut *arena }}, blob, index).take().unwrap_or_else(|| ::std::process::abort())
    }}
"#).unwrap();
    let zero = format!("{wire} {{ blob: __oxel_blob {{ slot: 0, length: 0 }} }}");
    let value = Value::aggregate(&name, public, rust.clone(), zero, true);
    adapters.values.insert(rust, value.clone());
    Ok(value)
}
