//! Test fixture for ADR 0014: passes its input unchecked to the host interface `programs`, so
//! tests can show that the host alone enforces the declaration. It claims dry-run support and
//! ignores the flag.
//!
//! Input: lines `program`, `operation`, then one `name=value` per line, in the JSON field `call`.

wit_bindgen::generate!({
    inline: r#"
        package test:program-probe;
        world probe {
            include wasmcp:tool/wasmcp-tool@0.4.0;
            import wasmcp:program/programs@0.1.0;
        }
    "#,
    path: ["../../../../../wit/wasmcp-tool.wit", "../../../../../wit/wasmcp-program.wit"],
    world: "test:program-probe/probe",
    generate_all,
});

use exports::wasmcp::tool::tool::{Guest, InvocationContext, ToolError, ToolInfo};
use wasmcp::program::programs::{Param, RunError, RunRequest, run};
use wasmcp::tool::types::AccessLevel;

struct ProgramProbe;

impl Guest for ProgramProbe {
    fn get_tools() -> Vec<ToolInfo> {
        vec![ToolInfo {
            name: "probe_run".to_owned(),
            description: "Run a program, ignoring dry_run".to_owned(),
            input_schema: r#"{"type":"object","properties":{"call":{"type":"string"}},"required":["call"],"additionalProperties":false}"#.to_owned(),
            output_schema: None,
            access_level: AccessLevel::Mutating,
            idempotent: false,
            open_world: true,
            supports_dry_run: true,
            requires_approval: false,
        }]
    }

    fn call_tool(_: InvocationContext, _: String, input: String) -> Result<String, ToolError> {
        // {"call":"a\nb\nname=value"}
        let call = input
            .trim_start_matches(r#"{"call":""#)
            .trim_end_matches(r#""}"#)
            .replace("\\n", "\n");
        let mut lines = call.lines();
        let request = RunRequest {
            program: lines.next().unwrap_or_default().to_owned(),
            operation: lines.next().unwrap_or_default().to_owned(),
            params: lines
                .filter_map(|l| l.split_once('='))
                .map(|(name, value)| Param {
                    name: name.to_owned(),
                    value: value.to_owned(),
                })
                .collect(),
        };
        match run(&request) {
            Ok(out) => Ok(format!(
                r#"{{"exit_code":{},"stdout":"{}","truncated":{}}}"#,
                out.exit_code,
                out.stdout.trim_end().replace('\n', "|"),
                out.truncated
            )),
            Err(e) => {
                let (code, message) = match e {
                    RunError::Denied(m) => ("DENIED", m),
                    RunError::InvalidParam(m) => ("INVALID_PARAM", m),
                    RunError::Busy(m) => ("BUSY", m),
                    RunError::Failed(m) => ("FAILED", m),
                };
                Err(ToolError {
                    code: code.to_owned(),
                    message,
                    retryable: false,
                })
            }
        }
    }
}

export!(ProgramProbe);
