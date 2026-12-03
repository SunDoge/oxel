//! Resolve native library artifacts from Cargo's build messages.

use std::{
    env, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use serde::Deserialize;

use crate::native_assets::NativeLibrary;

pub(super) struct Dependency {
    pub module: String,
    pub manifest: PathBuf,
}

#[derive(Deserialize)]
struct Artifact {
    manifest_path: PathBuf,
    target: Target,
    filenames: Vec<PathBuf>,
}

#[derive(Deserialize)]
struct Target {
    name: String,
    crate_types: Vec<String>,
}

impl Dependency {
    pub fn build(&self) -> io::Result<(NativeLibrary, Option<PathBuf>)> {
        let manifest = self.manifest.canonicalize()?;
        let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let output = Command::new(cargo)
            .current_dir(manifest.parent().expect("absolute manifest path"))
            .args([
                "build",
                "--release",
                "--locked",
                "--lib",
                "--target",
                "host-tuple",
                "--manifest-path",
            ])
            .arg(&manifest)
            .arg("--message-format=json-render-diagnostics")
            .stderr(Stdio::inherit())
            .output()?;
        if !output.status.success() {
            return Err(io::Error::other(format!(
                "cargo build failed with {}",
                output.status
            )));
        }

        let dynamic_name = format!(
            "{}{}{}",
            env::consts::DLL_PREFIX,
            self.module,
            env::consts::DLL_SUFFIX
        );
        for line in output.stdout.split(|&byte| byte == b'\n') {
            let Ok(artifact) = serde_json::from_slice::<Artifact>(line) else {
                continue;
            };
            if artifact.manifest_path != manifest
                && artifact.manifest_path.canonicalize().ok().as_ref() != Some(&manifest)
            {
                continue;
            }
            if !artifact.target.crate_types.iter().any(|ty| ty == "cdylib") {
                continue;
            }
            let dynamic = artifact
                .filenames
                .iter()
                .find(|path| path.file_name().is_some_and(|name| name == dynamic_name.as_str()))
                .ok_or_else(|| {
                    io::Error::other(format!(
                        "Cargo crate must produce {dynamic_name}; match the native module name to [lib].name"
                    ))
                })?;
            let archive = artifact
                .target
                .crate_types
                .iter()
                .any(|ty| ty == "staticlib")
                .then(|| archive(&artifact, &dynamic_name))
                .transpose()?;
            return Ok((
                NativeLibrary {
                    path: dynamic.clone(),
                    name: dynamic_name,
                },
                archive,
            ));
        }
        Err(io::Error::other(
            "Cargo package must declare cdylib in [lib].crate-type",
        ))
    }
}

fn archive(artifact: &Artifact, dynamic_name: &str) -> io::Result<PathBuf> {
    let msvc = format!("{}.lib", artifact.target.name);
    let unix = format!("lib{}.a", artifact.target.name);
    artifact
        .filenames
        .iter()
        .find(|path| {
            let name = path.file_name();
            name == Path::new(&msvc).file_name() || name == Path::new(&unix).file_name()
        })
        .cloned()
        .ok_or_else(|| io::Error::other(format!("no static archive reported for {dynamic_name}")))
}
