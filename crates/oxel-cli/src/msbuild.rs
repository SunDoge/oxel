//! Generate a C# consumer's references and copy rules for a local Oxel build.

use std::{
    collections::BTreeMap,
    fmt::Write,
    io,
    path::{Path, PathBuf},
};

use crate::{
    Dependency, NativeLibrary,
    sdk::{ASP_NET_CORE_NAME, Framework, msbuild_text},
    write_file,
};

pub(super) struct Export {
    pub path: PathBuf,
    pub framework: Framework,
    pub nuget: BTreeMap<String, String>,
    pub projects: Vec<PathBuf>,
}

impl Export {
    pub fn write(
        &self,
        dll: &Path,
        dependencies: &[Dependency],
        libraries: &[NativeLibrary],
    ) -> io::Result<()> {
        let dll = std::path::absolute(dll)?;
        let name = dll
            .file_stem()
            .and_then(|name| name.to_str())
            .ok_or_else(|| io::Error::other("invalid managed assembly filename"))?;
        let mut xml = String::from("<Project>\n  <ItemGroup>\n");
        assembly_reference(&mut xml, name, &dll)?;
        for dependency in dependencies {
            let file = dll.with_file_name(format!("{}.dll", dependency.name));
            assembly_reference(&mut xml, &dependency.name, &file)?;
        }
        if self.framework == Framework::AspNetCore {
            writeln!(
                xml,
                r#"    <FrameworkReference Include="{ASP_NET_CORE_NAME}" />"#
            )
            .unwrap();
        }
        // Let the consuming SDK choose runtime assets for its own target.
        for (id, version) in &self.nuget {
            writeln!(
                xml,
                r#"    <PackageReference Include="{id}" Version="[{version}]" />"#
            )
            .unwrap();
        }
        for project in &self.projects {
            project_reference(&mut xml, project)?;
        }
        for library in libraries {
            let path = escape_path(&dll.with_file_name(&library.name))?;
            let name = msbuild_text(&library.name);
            writeln!(
                xml,
                r#"    <Content Include="{path}" Link="{name}" CopyToOutputDirectory="Always" CopyToPublishDirectory="Always" />"#,
            )
            .unwrap();
        }
        xml.push_str("  </ItemGroup>\n</Project>\n");
        write_file(&self.path, xml.as_bytes())
    }
}

pub(super) fn project_reference(xml: &mut String, path: &Path) -> io::Result<()> {
    let path = escape_path(&std::path::absolute(path)?)?;
    writeln!(xml, r#"    <ProjectReference Include="{path}" />"#).unwrap();
    Ok(())
}

fn assembly_reference(xml: &mut String, name: &str, path: &Path) -> io::Result<()> {
    let name = msbuild_text(name);
    let path = escape_path(path)?;
    writeln!(
        xml,
        r#"    <Reference Include="{name}" HintPath="{path}" Private="true" />"#
    )
    .unwrap();
    Ok(())
}

fn escape_path(path: &Path) -> io::Result<String> {
    let path = path
        .to_str()
        .ok_or_else(|| io::Error::other("MSBuild paths must be UTF-8"))?;
    Ok(msbuild_text(path))
}
