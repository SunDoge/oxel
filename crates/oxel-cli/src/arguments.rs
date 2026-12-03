//! Declares the command surface and renders CLI usage diagnostics.

use std::{
    env,
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    process::ExitCode,
};

use oxel::{Diagnostic, Span};
use usage_rs::{Args, Cli, Error, Subcommands};

use crate::diagnostics::Format;

/// Compile and run CLR-native oxel programs.
#[derive(Cli)]
#[usage(bin = "oxel", version, unknown_flags = "error")]
struct CommandLine {
    /// Read project inputs from this oxel.toml file.
    #[usage(long, global)]
    manifest_path: Option<PathBuf>,
    /// Include embedded source debug symbols when compiling or running.
    #[usage(long, global)]
    debug: bool,
    /// Resolve .NET framework references from the selected SDK.
    #[usage(long, global)]
    framework: bool,
    /// Require an existing lock file for NuGet dependencies.
    #[usage(long, global)]
    locked: bool,
    /// Format compiler diagnostics.
    #[usage(long, global, value_enum, default = "text")]
    diagnostic_format: Format,
    #[usage(subcommand)]
    command: Command,
}

#[derive(Subcommands)]
enum Command {
    /// Generate a managed .NET assembly.
    Compile(CompileInputs),
    /// Check syntax and types.
    Check(CheckInputs),
    /// Format Oxel source files.
    Fmt(FmtInputs),
    /// Compile and run on CoreCLR.
    Run(RunInputs),
    /// Run a CoreCLR host and recompile its reloadable library on source changes.
    Dev(DevInputs),
    /// Compile and run Oxel unit tests on CoreCLR.
    Test(TestInputs),
    /// Publish a native executable with the .NET SDK.
    Publish(BuildInputs),
    /// Restore SDK dependencies and write the NuGet lock file.
    Restore(RestoreInputs),
    /// Generate Oxel native bindings from a C header or Rust C ABI exports.
    Bindgen(BindgenInputs),
    /// Start the language server over stdio.
    Lsp(EditorInputs),
}

#[derive(Args)]
struct CompileInputs {
    #[usage(flatten)]
    build: BuildInputs,
    /// Write MSBuild properties for a compiled managed library.
    #[usage(long)]
    msbuild_props: Option<PathBuf>,
}

#[derive(Args, Default)]
struct BuildInputs {
    /// Include a local CLR assembly.
    #[usage(long)]
    reference: Vec<PathBuf>,
    /// Source files. When omitted, read oxel.toml in the working directory.
    sources: Vec<PathBuf>,
}

#[derive(Args)]
struct CheckInputs {
    #[usage(flatten)]
    build: BuildInputs,
    /// Check the unit test module.
    #[usage(long)]
    tests: bool,
}

#[derive(Args)]
struct FmtInputs {
    /// Report unformatted files without modifying them.
    #[usage(long)]
    check: bool,
    /// Source files. When omitted, format all sources and tests in oxel.toml.
    sources: Vec<PathBuf>,
}

#[derive(Args)]
struct RunInputs {
    #[usage(flatten)]
    build: BuildInputs,
    /// Arguments passed to the program after --.
    #[usage(double_dash = "required")]
    arguments: Vec<OsString>,
}

#[derive(Args)]
struct DevInputs {
    #[usage(flatten)]
    run: RunInputs,
    /// Library manifest for the code reloaded by the running host.
    #[usage(long)]
    reload_manifest: PathBuf,
}

#[derive(Args)]
struct TestInputs {
    #[usage(flatten)]
    build: BuildInputs,
    /// Select tests whose names contain this case-sensitive text.
    #[usage(long)]
    filter: Option<String>,
    /// Run matching tests marked with #[ignore] as well.
    #[usage(long)]
    include_ignored: bool,
    /// List matching tests without running them.
    #[usage(long)]
    list: bool,
}

#[derive(Args)]
struct RestoreInputs {
    /// Restore the Native AOT graph.
    #[usage(long)]
    native: bool,
}

#[derive(Args)]
pub(super) struct BindgenInputs {
    /// C header (.h) or Rust source file containing C ABI exports.
    pub source: PathBuf,
    /// Library name as used by the CLR loader.
    #[usage(long)]
    pub library: String,
    /// Write the generated Oxel source to this file instead of standard output.
    #[usage(long, short = 'o')]
    pub output: Option<PathBuf>,
    /// Write Rust C ABI adapters here and include the file in the Rust ABI module.
    #[usage(long)]
    pub rust_output: Option<PathBuf>,
}

#[derive(Args)]
struct EditorInputs {
    /// Include a local CLR assembly.
    #[usage(long)]
    reference: Vec<PathBuf>,
    /// Include a source file in the editor's module.
    #[usage(long)]
    source: Vec<PathBuf>,
    /// Include the manifest's test source files in the editor module.
    #[usage(long)]
    tests: bool,
}

pub(super) enum Action {
    Compile,
    Check {
        tests: bool,
    },
    Fmt {
        check: bool,
    },
    Run,
    Test {
        filter: Option<String>,
        include_ignored: bool,
        list: bool,
    },
    Publish,
    Restore,
    Bindgen(BindgenInputs),
    Lsp {
        tests: bool,
    },
}

pub(super) struct Options {
    pub action: Action,
    pub format: Format,
    pub debug: bool,
    pub framework: bool,
    pub locked: bool,
    pub manifest_path: Option<PathBuf>,
    pub native: bool,
    pub sources: Vec<PathBuf>,
    pub references: Vec<PathBuf>,
    pub arguments: Vec<OsString>,
    pub reload_manifest: Option<PathBuf>,
    pub msbuild_props: Option<PathBuf>,
}

pub(super) fn parse() -> Result<Options, ExitCode> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let argv: Vec<_> = args.iter().map(OsString::as_os_str).collect();
    if usage_rs::is_spec_request(CommandLine::command(), &argv) {
        print!("{}", CommandLine::to_kdl());
        return Err(ExitCode::SUCCESS);
    }
    let parsed = match CommandLine::parse_from(&argv) {
        Ok(parsed) => parsed,
        Err(Error::Help { cmd, long }) => {
            print!(
                "{}",
                CommandLine::render_help(cmd, long).unwrap_or_default()
            );
            return Err(ExitCode::SUCCESS);
        }
        Err(Error::Version { .. }) => {
            println!("oxel {}", env!("CARGO_PKG_VERSION"));
            return Err(ExitCode::SUCCESS);
        }
        Err(error) => {
            let message = usage_rs::render_failure_plain(CommandLine::spec(), &argv, &error);
            let message = message.strip_prefix("error: ").unwrap_or(&message);
            return Err(usage_error(requested_format(&argv), message.trim_end()));
        }
    };
    let format = parsed.diagnostic_format;
    if !matches!(parsed.command, Command::Run(_) | Command::Dev(_))
        && argv.contains(&OsStr::new("--"))
    {
        return Err(usage_error(format, "only oxel run and dev accept --"));
    }
    if parsed.debug && !matches!(parsed.command, Command::Compile(_) | Command::Run(_)) {
        return Err(usage_error(
            format,
            "--debug is available for oxel compile and run",
        ));
    }
    let mut native = false;
    let mut arguments = Vec::new();
    let mut reload_manifest = None;
    let mut msbuild_props = None;
    let (action, build) = match parsed.command {
        Command::Compile(compile) => {
            msbuild_props = compile.msbuild_props;
            (Action::Compile, compile.build)
        }
        Command::Check(check) => (Action::Check { tests: check.tests }, check.build),
        Command::Fmt(inputs) => (
            Action::Fmt {
                check: inputs.check,
            },
            BuildInputs {
                sources: inputs.sources,
                ..BuildInputs::default()
            },
        ),
        Command::Run(run) => {
            arguments = run.arguments;
            (Action::Run, run.build)
        }
        Command::Dev(dev) => {
            reload_manifest = Some(dev.reload_manifest);
            arguments = dev.run.arguments;
            (Action::Run, dev.run.build)
        }
        Command::Test(test) => (
            Action::Test {
                filter: test.filter,
                include_ignored: test.include_ignored,
                list: test.list,
            },
            test.build,
        ),
        Command::Publish(build) => {
            native = true;
            (Action::Publish, build)
        }
        Command::Restore(restore) => {
            native = restore.native;
            (Action::Restore, BuildInputs::default())
        }
        Command::Bindgen(inputs) => {
            if parsed.framework || parsed.locked || parsed.manifest_path.is_some() {
                return Err(usage_error(
                    format,
                    "bindgen reads a native ABI source file and does not use project or SDK flags",
                ));
            }
            (Action::Bindgen(inputs), BuildInputs::default())
        }
        Command::Lsp(editor) => (
            Action::Lsp {
                tests: editor.tests,
            },
            BuildInputs {
                sources: editor.source,
                reference: editor.reference,
            },
        ),
    };
    Ok(Options {
        action,
        format,
        debug: parsed.debug,
        framework: parsed.framework,
        locked: parsed.locked,
        manifest_path: parsed.manifest_path,
        native,
        sources: build.sources,
        references: build.reference,
        arguments,
        reload_manifest,
        msbuild_props,
    })
}

pub(super) fn usage_error(format: Format, message: &str) -> ExitCode {
    format.print(
        Path::new("<command line>"),
        "",
        &Diagnostic::new("E0001", Span::default(), message),
    );
    ExitCode::from(2)
}

// A parse error has no typed options. Respect the requested diagnostic format
// even then, stopping at the delimiter before application arguments.
fn requested_format(argv: &[&OsStr]) -> Format {
    let end = argv
        .iter()
        .position(|arg| *arg == "--")
        .unwrap_or(argv.len());
    let mut args = argv[..end].iter().filter_map(|arg| arg.to_str());
    let mut format = Format::default();
    while let Some(arg) = args.next() {
        let value = if arg == "--diagnostic-format" {
            args.next()
        } else {
            arg.strip_prefix("--diagnostic-format=")
        };
        if let Some(requested) = value.and_then(<Format as usage_rs::spec::ValueEnum>::from_choice)
        {
            format = requested;
        }
    }
    format
}
