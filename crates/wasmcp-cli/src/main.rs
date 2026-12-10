use std::env;
use std::io::{self, Write};
use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");

const HELP_TEXT: &str = "\
wasmcp — WebAssembly Component MCP Runtime (scaffold)

Usage:
  wasmcp [--help | --version]

Planned MVP subcommands:
  serve       Start MCP STDIO server
  call        Invoke a tool directly through policy and sandbox
  install     Install and SHA-256 pin a WASM component
  remove      Remove an installed component
  list        List installed components and tools
  info        Inspect a component and its capabilities
  validate    Validate manifests and agent profiles
  doctor      Verify runtime, registry integrity, and config
";

fn run<I, S>(args: I, out: &mut dyn Write, err: &mut dyn Write) -> ExitCode
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut iter = args.into_iter();
    let _program = iter.next();

    match iter.next().as_ref().map(AsRef::as_ref) {
        None | Some("-h" | "--help") => {
            let _ = out.write_all(HELP_TEXT.as_bytes());
            ExitCode::SUCCESS
        }
        Some("-V" | "--version") => {
            let _ = writeln!(out, "wasmcp {VERSION}");
            ExitCode::SUCCESS
        }
        Some(other) => {
            let _ = writeln!(
                err,
                "wasmcp: command `{other}` is not implemented yet (run `wasmcp --help`)"
            );
            ExitCode::from(2)
        }
    }
}

fn main() -> ExitCode {
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    run(env::args(), &mut stdout, &mut stderr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prints_version_on_version_flag() {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(["wasmcp", "--version"], &mut out, &mut err);
        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(String::from_utf8_lossy(&out), format!("wasmcp {VERSION}\n"));
        assert!(err.is_empty());
    }

    #[test]
    fn prints_help_with_no_args() {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(["wasmcp"], &mut out, &mut err);
        assert_eq!(code, ExitCode::SUCCESS);
        assert!(String::from_utf8_lossy(&out).contains("Usage:"));
        assert!(err.is_empty());
    }

    #[test]
    fn rejects_unimplemented_command_on_stderr() {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(["wasmcp", "serve"], &mut out, &mut err);
        assert_eq!(code, ExitCode::from(2));
        assert!(out.is_empty());
        assert!(String::from_utf8_lossy(&err).contains("not implemented yet"));
    }
}
