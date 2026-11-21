//! Instantiate value shapes for same-file Rust types with concrete type arguments.

use super::*;
use syn::{GenericArgument, GenericParam, Generics, PathArguments, visit_mut::VisitMut as _};

#[derive(Clone, Copy)]
enum Definition<'a> {
    Record(&'a ItemStruct),
    Enum(&'a ItemEnum),
    Alias(&'a syn::ItemType),
}

impl<'a> Definition<'a> {
    fn generics(self) -> &'a Generics {
        match self {
            Self::Record(item) => &item.generics,
            Self::Enum(item) => &item.generics,
            Self::Alias(item) => &item.generics,
        }
    }

    fn ident(self) -> &'a syn::Ident {
        match self {
            Self::Record(item) => &item.ident,
            Self::Enum(item) => &item.ident,
            Self::Alias(item) => &item.ident,
        }
    }
}

fn application<'ty, 'rust>(
    ty: &'ty Type,
    types: &NativeTypes<'rust>,
) -> Option<(Definition<'rust>, &'ty PathArguments)> {
    let Type::Path(path) = ty else { return None };
    if path.qself.is_some() || path.path.leading_colon.is_some() || path.path.segments.len() != 1 {
        return None;
    }
    let segment = path.path.segments.first()?;
    let name = segment.ident.unraw().to_string();
    let definition = if let Some(item) = types.definitions.get(&name) {
        Definition::Record(item)
    } else if let Some(item) = types.enums.get(&name) {
        Definition::Enum(item)
    } else {
        Definition::Alias(types.aliases.get(&name)?)
    };
    (!definition.generics().params.is_empty() || !segment.arguments.is_empty())
        .then_some((definition, &segment.arguments))
}

pub(super) fn declared_application(ty: &Type, types: &NativeTypes<'_>) -> bool {
    application(ty, types).is_some()
}

pub(super) fn resolve(
    output: &mut String,
    types: &mut NativeTypes<'_>,
    ty: &Type,
) -> syn::Result<Option<Value>> {
    let Some((definition, arguments)) = application(ty, types) else {
        return Ok(None);
    };
    let (mut substitutions, arguments) =
        substitutions(definition.generics(), arguments, ty.span())?;
    let name = definition.ident().unraw().to_string();
    let values = arguments
        .iter()
        .map(|arg| resolve_value(output, types, arg))
        .collect::<syn::Result<Vec<_>>>()?;
    let constructor = format!("super::{}", definition.ident());
    let rust = format!(
        "{constructor}<{}>",
        values
            .iter()
            .map(|value| value.rust.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );
    if let Some(value) = types
        .bridge
        .as_ref()
        .expect("adapter mode")
        .values
        .get(&rust)
    {
        return Ok(Some(value.clone()));
    }
    if let Definition::Alias(alias) = definition {
        check_attributes(&alias.attrs, &[])?;
        let value = with_specialization(types, &rust, ty.span(), |types| {
            let mut target = (*alias.ty).clone();
            substitutions.visit_type_mut(&mut target);
            resolve_value(output, types, &target)
        })?;
        types
            .bridge
            .as_mut()
            .expect("adapter mode")
            .values
            .insert(rust, value.clone());
        return Ok(Some(value));
    }
    let suffix = match values.as_slice() {
        [arg] if oxel::valid_identifier(&arg.public) && arg.public.len() <= 32 => {
            arg.public.clone()
        }
        _ => blake3::hash(rust.as_bytes()).to_hex()[..16].to_owned(),
    };
    let public_name = format!("{name}_{suffix}");
    reserve(types, &public_name, ty.span())?;
    let ident = syn::Ident::new(&public_name, ty.span());
    with_specialization(types, &rust, ty.span(), |types| match definition {
        Definition::Record(item) => {
            let mut item = item.clone();
            item.ident = ident;
            item.generics = Generics::default();
            substitutions.visit_fields_mut(&mut item.fields);
            get_record(output, types, &item, (&rust, &constructor))
        }
        Definition::Enum(item) => {
            let mut item = item.clone();
            item.ident = ident;
            item.generics = Generics::default();
            for variant in &mut item.variants {
                substitutions.visit_fields_mut(&mut variant.fields);
            }
            get_enum(output, types, &item, None, (&rust, &constructor))
        }
        Definition::Alias(_) => unreachable!("handled before creating a specialized type"),
    })
    .map(Some)
}

fn with_specialization<T>(
    types: &mut NativeTypes<'_>,
    name: &str,
    span: RustSpan,
    emit: impl FnOnce(&mut NativeTypes<'_>) -> syn::Result<T>,
) -> syn::Result<T> {
    let active = &mut types
        .bridge
        .as_mut()
        .expect("adapter mode")
        .active_specializations;
    if active.len() >= 64 || !active.insert(name.to_owned()) {
        return Err(syn::Error::new(span, "recursive Rust generic value layout"));
    }
    let result = emit(types);
    types
        .bridge
        .as_mut()
        .expect("adapter mode")
        .active_specializations
        .remove(name);
    result
}

struct Substitutions(HashMap<String, Type>);

impl syn::visit_mut::VisitMut for Substitutions {
    fn visit_type_mut(&mut self, ty: &mut Type) {
        if let Some(name) = simple_type(ty)
            && let Some(replacement) = self.0.get(&name)
        {
            *ty = replacement.clone();
            return;
        }
        syn::visit_mut::visit_type_mut(self, ty);
    }
}

fn substitutions(
    generics: &Generics,
    arguments: &PathArguments,
    span: RustSpan,
) -> syn::Result<(Substitutions, Vec<Type>)> {
    let error = || {
        syn::Error::new(
            span,
            "Rust adapters require concrete type arguments; lifetime and const parameters are unsupported",
        )
    };
    let given = match arguments {
        PathArguments::None => None,
        PathArguments::AngleBracketed(arguments) => Some(arguments.args.iter()),
        _ => return Err(error()),
    };
    let mut given = given.into_iter().flatten();
    let mut substitutions = Substitutions(HashMap::new());
    let mut values = Vec::new();
    for parameter in &generics.params {
        let GenericParam::Type(parameter) = parameter else {
            return Err(error());
        };
        let value = match given.next() {
            Some(GenericArgument::Type(ty)) => ty.clone(),
            None => {
                let mut ty = parameter.default.clone().ok_or_else(error)?;
                substitutions.visit_type_mut(&mut ty);
                ty
            }
            _ => return Err(error()),
        };
        substitutions
            .0
            .insert(parameter.ident.unraw().to_string(), value.clone());
        values.push(value);
    }
    if given.next().is_some() {
        return Err(error());
    }
    Ok((substitutions, values))
}
