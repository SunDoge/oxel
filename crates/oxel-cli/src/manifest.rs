//! Loads the CLI's declarative inputs for one oxel project.

use std::{
    collections::{BTreeMap, HashSet},
    fs, io,
    ops::Range,
    path::{Path, PathBuf},
    process::ExitCode,
};

use oxel::{AssemblyKind, Diagnostic, Span};
use serde::Deserialize;
use toml::Spanned;

use crate::{
    cargo_native,
    diagnostics::Format,
    native_assets::{NativeLibrary, StaticLibrary},
    sdk::{ASP_NET_CORE_NAME, CORE_NAME, Framework},
};

pub(super) const DEFAULT: &str = "oxel.toml";

pub(super) struct Manifest {
    pub content_hash: blake3::Hash,
    pub name: String,
    pub kind: AssemblyKind,
    pub sources: Vec<PathBuf>,
    pub test_sources: Vec<PathBuf>,
    pub references: Vec<PathBuf>,
    pub project_references: Vec<PathBuf>,
    pub project_cache: Option<ProjectCache>,
    pub native_libraries: Vec<NativeLibrary>,
    pub aot_dynamic_libraries: Vec<NativeLibrary>,
    pub static_libraries: Vec<StaticLibrary>,
    pub cargo_dependencies: Vec<cargo_native::Dependency>,
    pub nuget: BTreeMap<String, String>,
    pub framework: Framework,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProjectCache {
    #[serde(default)]
    pub inputs: Vec<PathBuf>,
    #[serde(default)]
    pub tool_env: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    package: Package,
    #[serde(default)]
    nuget: BTreeMap<String, Spanned<String>>,
    #[serde(default)]
    native: BTreeMap<String, NativeModule>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NativeModule {
    dynamic: Option<Spanned<PathBuf>>,
    cargo: Option<Spanned<PathBuf>>,
    #[serde(default, rename = "static")]
    archives: Vec<Spanned<PathBuf>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Package {
    name: Spanned<String>,
    kind: Option<Spanned<String>>,
    sources: Spanned<Vec<Spanned<PathBuf>>>,
    #[serde(default)]
    test_sources: Vec<Spanned<PathBuf>>,
    #[serde(default)]
    references: Vec<Spanned<PathBuf>>,
    #[serde(default)]
    project_references: Vec<Spanned<PathBuf>>,
    project_cache: Option<Spanned<ProjectCache>>,
    #[serde(default)]
    native_libraries: Vec<Spanned<PathBuf>>,
    #[serde(default)]
    framework: bool,
    #[serde(default)]
    framework_references: Vec<Spanned<String>>,
}

impl Manifest {
    pub(super) fn load(path: &Path, format: Format) -> Result<Self, ExitCode> {
        let source = fs::read_to_string(path).map_err(|error| {
            format.error(
                path,
                "E0008",
                format!("could not read project manifest: {error}"),
            )
        })?;
        Self::parse(&source, directory(path)).map_err(|error| {
            format.print(path, &source, &error);
            ExitCode::FAILURE
        })
    }

    pub fn build_cargo_dependencies(&mut self) -> io::Result<()> {
        let mut names: HashSet<_> = self
            .native_libraries
            .iter()
            .map(|item| item.name.to_ascii_lowercase())
            .collect();
        for dependency in &self.cargo_dependencies {
            let (library, archive) = dependency.build().map_err(|error| {
                io::Error::other(format!(
                    "could not build native module '{}' from '{}': {error}",
                    dependency.module,
                    dependency.manifest.display()
                ))
            })?;
            if !names.insert(library.name.to_ascii_lowercase()) {
                return Err(io::Error::other(format!(
                    "duplicate native library filename '{}'",
                    library.name
                )));
            }
            if let Some(archive) = archive {
                self.static_libraries.push(StaticLibrary {
                    module: dependency.module.clone(),
                    archives: vec![archive],
                });
            } else {
                self.aot_dynamic_libraries.push(NativeLibrary {
                    path: library.path.clone(),
                    name: library.name.clone(),
                });
            }
            self.native_libraries.push(library);
        }
        Ok(())
    }

    fn parse(source: &str, directory: &Path) -> Result<Self, Diagnostic> {
        let Document {
            package,
            nuget,
            native,
        } = toml::from_str(source).map_err(|error: toml::de::Error| {
            invalid(error.span().unwrap_or_default(), error.message())
        })?;
        let kind = match &package.kind {
            None => AssemblyKind::Executable,
            Some(kind) => match kind.get_ref().as_str() {
                "executable" => AssemblyKind::Executable,
                "library" => AssemblyKind::Library,
                _ => {
                    return Err(invalid(
                        kind.span(),
                        "package.kind must be 'executable' or 'library'",
                    ));
                }
            },
        };
        if !kind.valid_name(package.name.get_ref()) {
            let message = match kind {
                AssemblyKind::Executable => "invalid package assembly name",
                AssemblyKind::Library => {
                    "library package name must be a dotted CLR namespace using Oxel identifiers"
                }
            };
            return Err(invalid(package.name.span(), message));
        }
        if package.sources.get_ref().is_empty() {
            return Err(invalid(
                package.sources.span(),
                "package.sources must list at least one file",
            ));
        }
        let mut source_paths = HashSet::new();
        let sources = resolve(
            directory,
            package.sources.into_inner(),
            "source",
            &mut source_paths,
        )?;
        let test_sources = resolve(
            directory,
            package.test_sources,
            "test source",
            &mut source_paths,
        )?;
        for project in &package.project_references {
            if project
                .get_ref()
                .extension()
                .is_none_or(|ext| ext != "csproj")
            {
                return Err(invalid(
                    project.span(),
                    "package.project_references must list .csproj files",
                ));
            }
        }
        let project_references = resolve(
            directory,
            package.project_references,
            "managed project",
            &mut HashSet::new(),
        )?;
        let project_cache = package
            .project_cache
            .map(|cache| {
                let span = cache.span();
                let mut cache = cache.into_inner();
                if project_references.is_empty() {
                    return Err(invalid(
                        span,
                        "package.project_cache requires project_references",
                    ));
                }
                if cache.inputs.iter().any(|path| path.as_os_str().is_empty()) {
                    return Err(invalid(span, "project cache paths must not be empty"));
                }
                if cache.tool_env.iter().any(|name| {
                    name.is_empty()
                        || !name
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
                }) {
                    return Err(invalid(
                        span,
                        "project cache tool_env must name environment variables",
                    ));
                }
                cache.inputs = cache
                    .inputs
                    .into_iter()
                    .map(|path| directory.join(path))
                    .collect();
                cache
                    .inputs
                    .extend(project_references.iter().map(|project| {
                        project
                            .parent()
                            .filter(|parent| !parent.as_os_str().is_empty())
                            .unwrap_or_else(|| Path::new("."))
                            .to_path_buf()
                    }));
                cache.inputs.sort();
                cache.inputs.dedup();
                Ok(cache)
            })
            .transpose()?;
        let mut framework = if package.framework || !project_references.is_empty() {
            Framework::Core
        } else {
            Framework::None
        };
        let mut framework_names = HashSet::new();
        for reference in &package.framework_references {
            let name = reference.get_ref().as_str();
            if !framework_names.insert(name) {
                return Err(invalid(
                    reference.span(),
                    format!("duplicate framework reference '{name}'"),
                ));
            }
            match name {
                ASP_NET_CORE_NAME => framework = Framework::AspNetCore,
                CORE_NAME if framework == Framework::None => framework = Framework::Core,
                CORE_NAME => {}
                _ => {
                    return Err(invalid(
                        reference.span(),
                        format!("unsupported framework reference '{name}'"),
                    ));
                }
            }
        }
        let mut dynamic = package.native_libraries;
        let mut aot_dynamic = dynamic.clone();
        let mut static_libraries = Vec::new();
        let mut cargo_dependencies = Vec::new();
        for (module, entry) in native {
            let span = entry
                .cargo
                .as_ref()
                .or(entry.dynamic.as_ref())
                .map(Spanned::span)
                .or_else(|| entry.archives.first().map(Spanned::span))
                .unwrap_or_default();
            if module.is_empty()
                || !module
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'-' | b'.'))
            {
                return Err(invalid(
                    span,
                    format!("invalid native module name '{module}'"),
                ));
            }
            if let Some(cargo) = entry.cargo {
                if entry.dynamic.is_some() || !entry.archives.is_empty() {
                    return Err(invalid(
                        span,
                        "cargo cannot be combined with dynamic or static paths",
                    ));
                }
                if cargo.get_ref().file_name().and_then(|name| name.to_str()) != Some("Cargo.toml")
                {
                    return Err(invalid(
                        span,
                        "cargo must name the native package's Cargo.toml",
                    ));
                }
                cargo_dependencies.push(cargo_native::Dependency {
                    module,
                    manifest: directory.join(cargo.into_inner()),
                });
                continue;
            }
            if entry.dynamic.is_none() && entry.archives.is_empty() {
                return Err(invalid(
                    span,
                    format!(
                        "native module '{module}' needs a Cargo package, dynamic library or static archives"
                    ),
                ));
            }
            if let Some(library) = entry.dynamic {
                if entry.archives.is_empty() {
                    aot_dynamic.push(library.clone());
                }
                dynamic.push(library);
            }
            if !entry.archives.is_empty() {
                let archives = entry
                    .archives
                    .into_iter()
                    .map(|path| {
                        if !matches!(
                            path.get_ref().extension().and_then(|ext| ext.to_str()),
                            Some("a" | "lib")
                        ) {
                            return Err(invalid(
                                path.span(),
                                "static native libraries must be .a or .lib archives",
                            ));
                        }
                        Ok(directory.join(path.into_inner()))
                    })
                    .collect::<Result<_, _>>()?;
                static_libraries.push(StaticLibrary { module, archives });
            }
        }
        Ok(Self {
            content_hash: blake3::hash(source.as_bytes()),
            name: package.name.into_inner(),
            kind,
            sources,
            test_sources,
            references: resolve(
                directory,
                package.references,
                "reference",
                &mut HashSet::new(),
            )?,
            project_references,
            project_cache,
            native_libraries: native_libraries(directory, dynamic)?,
            aot_dynamic_libraries: native_libraries(directory, aot_dynamic)?,
            static_libraries,
            cargo_dependencies,
            nuget: packages(nuget)?,
            framework,
        })
    }
}

fn native_libraries(
    directory: &Path,
    entries: Vec<Spanned<PathBuf>>,
) -> Result<Vec<NativeLibrary>, Diagnostic> {
    let mut names = HashSet::new();
    entries
        .into_iter()
        .map(|entry| {
            let path = entry.get_ref();
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .filter(|name| !name.contains('\0'))
                .ok_or_else(|| invalid(entry.span(), "native library path must name a file"))?;
            if !names.insert(name.to_ascii_lowercase()) {
                return Err(invalid(
                    entry.span(),
                    format!("duplicate native library filename '{name}'"),
                ));
            }
            Ok(NativeLibrary {
                path: directory.join(path),
                name: name.to_owned(),
            })
        })
        .collect()
}

fn packages(
    entries: BTreeMap<String, Spanned<String>>,
) -> Result<BTreeMap<String, String>, Diagnostic> {
    let mut names = HashSet::new();
    entries
        .into_iter()
        .map(|(id, version)| {
            if id.is_empty()
                || !id
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'.' | b'_' | b'-'))
            {
                return Err(invalid(
                    version.span(),
                    format!("invalid NuGet package ID '{id}'"),
                ));
            }
            if !names.insert(id.to_ascii_lowercase()) {
                return Err(invalid(
                    version.span(),
                    format!("duplicate NuGet package ID '{id}'"),
                ));
            }
            let value = version.get_ref();
            if !value.as_bytes().first().is_some_and(u8::is_ascii_digit)
                || !value
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'.' | b'+' | b'-'))
            {
                return Err(invalid(
                    version.span(),
                    "NuGet dependencies require an exact package version",
                ));
            }
            Ok((id, version.into_inner()))
        })
        .collect()
}

pub(super) fn directory(path: &Path) -> &Path {
    path.parent().unwrap_or_else(|| Path::new(""))
}

fn resolve(
    directory: &Path,
    entries: Vec<Spanned<PathBuf>>,
    kind: &str,
    seen: &mut HashSet<PathBuf>,
) -> Result<Vec<PathBuf>, Diagnostic> {
    entries
        .into_iter()
        .map(|entry| {
            if entry.get_ref().as_os_str().is_empty() {
                return Err(invalid(
                    entry.span(),
                    format!("{kind} path must not be empty"),
                ));
            }
            let path = directory.join(entry.get_ref());
            let identity = path.canonicalize().unwrap_or_else(|_| path.clone());
            if !seen.insert(identity) {
                return Err(invalid(
                    entry.span(),
                    format!("duplicate {kind} path '{}'", path.display()),
                ));
            }
            Ok(path)
        })
        .collect()
}

fn invalid(range: Range<usize>, message: impl Into<String>) -> Diagnostic {
    Diagnostic::new(
        "E0008",
        Span {
            start: range.start,
            end: range.end,
        },
        message,
    )
}
