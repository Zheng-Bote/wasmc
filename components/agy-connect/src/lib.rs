//! Connector for the Antigravity CLI `agy` (ADR 0014). The host starts the program; this
//! component only passes values and reads the result.

use wasmcp_sdk::{
    AccessLevel as SdkAccessLevel, Deserialize, InvocationContext as SdkInvocationContext,
    JsonSchema, Serialize, ToolError as SdkToolError, ToolRegistry, wasmcp_tool,
};

wit_bindgen::generate!({
    inline: r#"
        package wasmcp:agy-connect;
        world agy-connect {
            include wasmcp:tool/wasmcp-tool@0.4.0;
            import wasmcp:program/programs@0.1.0;
        }
    "#,
    path: ["../../wit/wasmcp-tool.wit", "../../wit/wasmcp-program.wit"],
    world: "wasmcp:agy-connect/agy-connect",
    generate_all,
});

use exports::wasmcp::tool::tool::{Guest, InvocationContext, ToolError, ToolInfo};
use wasmcp::program::programs::{Param, RunError, RunOutput, RunRequest, run};
use wasmcp::tool::types::AccessLevel;

const PROGRAM: &str = "agy";
/// Exit code of `agy` when `--print-timeout` ends the turn.
const EXIT_PRINT_TIMEOUT: i32 = 3;
const MAX_ERROR_CHARS: usize = 2000;

fn run_agy(operation: &str, params: Vec<Param>) -> Result<RunOutput, SdkToolError> {
    run(&RunRequest {
        program: PROGRAM.to_owned(),
        operation: operation.to_owned(),
        params,
    })
    .map_err(|e| match e {
        RunError::Denied(m) => SdkToolError::permanent("AGY_DENIED", m),
        RunError::InvalidParam(m) => SdkToolError::permanent("INVALID_INPUT", m),
        RunError::Busy(m) => SdkToolError::retryable("AGY_BUSY", m),
        RunError::Failed(m) => SdkToolError::permanent("AGY_FAILED", m),
    })
}

/// The end of the error output, where `agy` writes the cause.
fn error_text(out: &RunOutput) -> String {
    let text = out.stderr.trim();
    let skip = text.chars().count().saturating_sub(MAX_ERROR_CHARS);
    format!(
        "agy ended with exit code {}: {}",
        out.exit_code,
        text.chars().skip(skip).collect::<String>()
    )
}

/// The result object of `--output-format json`. Other fields are ignored.
#[derive(Deserialize)]
struct AgyResult {
    conversation_id: String,
    status: String,
    #[serde(default)]
    response: String,
    #[serde(default)]
    denied_actions: Vec<DeniedAction>,
    #[serde(default)]
    usage: Usage,
}

#[derive(Deserialize)]
struct DeniedAction {
    action: String,
}

#[derive(Default, Deserialize, Serialize, JsonSchema)]
struct Usage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    total_tokens: u64,
}

#[derive(Deserialize, JsonSchema)]
struct AgyPromptInput {
    /// The request, at most 100000 bytes. Name the files agy should read; it cannot run shell
    /// commands, so include command output such as a diff in the text.
    prompt: String,
    /// Continue an earlier conversation: the `conversation_id` of a previous result.
    #[serde(default)]
    conversation_id: Option<String>,
    /// Model ID from `agy_list_models`. Without it agy uses its own default.
    #[serde(default)]
    model: Option<String>,
}

#[derive(Serialize, JsonSchema)]
struct AgyAnswer {
    answer: String,
    conversation_id: String,
    /// Actions that agy wanted to take and that its permissions refused. With a refused action
    /// the answer may be empty.
    denied_actions: Vec<String>,
    usage: Usage,
}

fn prompt_agy(
    operation: &str,
    input: AgyPromptInput,
    retry_after_timeout: bool,
) -> Result<AgyAnswer, SdkToolError> {
    if input.prompt.trim().is_empty() {
        return Err(SdkToolError::permanent(
            "INVALID_INPUT",
            "`prompt` must not be empty",
        ));
    }
    let param = |name: &str, value: String| Param {
        name: name.to_owned(),
        value,
    };
    let out = run_agy(
        operation,
        vec![
            param("conversation", input.conversation_id.unwrap_or_default()),
            param("model", input.model.unwrap_or_default()),
            param("prompt", input.prompt),
        ],
    )?;
    if out.exit_code == EXIT_PRINT_TIMEOUT {
        return Err(SdkToolError {
            code: "AGY_TIMEOUT".to_owned(),
            message: "agy did not finish within its time limit".to_owned(),
            retryable: retry_after_timeout,
        });
    }
    if out.exit_code != 0 {
        return Err(SdkToolError::permanent("AGY_FAILED", error_text(&out)));
    }
    let result: AgyResult = serde_json::from_str(out.stdout.trim()).map_err(|e| {
        // `truncated` may also mean a long error output next to a complete answer.
        if out.truncated {
            return SdkToolError::permanent(
                "AGY_OUTPUT_TOO_LARGE",
                "the answer of agy is larger than the host limit; ask for a shorter one",
            );
        }
        SdkToolError::permanent(
            "AGY_INVALID_RESPONSE",
            format!("agy returned unexpected JSON: {e}"),
        )
    })?;
    if result.status != "SUCCESS" {
        return Err(SdkToolError::permanent(
            "AGY_FAILED",
            format!("agy reported status `{}`", result.status),
        ));
    }
    Ok(AgyAnswer {
        answer: result.response.trim_end().to_owned(),
        conversation_id: result.conversation_id,
        denied_actions: result
            .denied_actions
            .into_iter()
            .map(|d| d.action)
            .collect(),
        usage: result.usage,
    })
}

#[wasmcp_tool(
    description = "Ask the Antigravity CLI agy. It can read files of the workspace and the web, but cannot change files or run commands",
    access = "mutating",
    idempotent = false,
    open_world = true
)]
fn agy_ask(input: AgyPromptInput) -> Result<AgyAnswer, SdkToolError> {
    prompt_agy("ask", input, true)
}

#[wasmcp_tool(
    description = "Let the Antigravity CLI agy change files of the workspace (requires approval). It cannot run shell commands",
    access = "mutating",
    idempotent = false,
    open_world = true,
    requires_approval = true
)]
fn agy_edit(input: AgyPromptInput) -> Result<AgyAnswer, SdkToolError> {
    // After a timeout some files may already have changed, so a retry is not safe.
    prompt_agy("edit", input, false)
}

#[derive(Deserialize, JsonSchema)]
struct AgyListModelsInput {}

#[derive(Serialize, JsonSchema)]
struct AgyModel {
    id: String,
    name: String,
}

#[derive(Serialize, JsonSchema)]
struct AgyModels {
    models: Vec<AgyModel>,
}

#[wasmcp_tool(
    description = "List the models that the Antigravity CLI agy offers",
    access = "read_only",
    idempotent = true,
    open_world = true
)]
fn agy_list_models(_input: AgyListModelsInput) -> Result<AgyModels, SdkToolError> {
    let out = run_agy("models", Vec::new())?;
    if out.exit_code != 0 {
        return Err(SdkToolError::permanent("AGY_FAILED", error_text(&out)));
    }
    // One model per line: `<id>\t<name>`. Other lines are progress messages.
    let models: Vec<_> = out
        .stdout
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(id, name)| AgyModel {
            id: id.trim().to_owned(),
            name: name.trim().to_owned(),
        })
        .collect();
    if models.is_empty() {
        return Err(SdkToolError::permanent(
            "AGY_INVALID_RESPONSE",
            "agy listed no models",
        ));
    }
    Ok(AgyModels { models })
}

fn registry() -> ToolRegistry {
    ToolRegistry::new()
        .register(agy_ask_registration())
        .register(agy_edit_registration())
        .register(agy_list_models_registration())
}

struct AgyConnectComponent;

impl Guest for AgyConnectComponent {
    fn get_tools() -> Vec<ToolInfo> {
        registry()
            .specs()
            .into_iter()
            .map(|spec| ToolInfo {
                name: spec.name,
                description: spec.description,
                input_schema: spec.input_schema,
                output_schema: spec.output_schema,
                access_level: match spec.access_level {
                    SdkAccessLevel::ReadOnly => AccessLevel::ReadOnly,
                    SdkAccessLevel::Mutating => AccessLevel::Mutating,
                    SdkAccessLevel::Destructive => AccessLevel::Destructive,
                },
                idempotent: spec.idempotent,
                open_world: spec.open_world,
                supports_dry_run: spec.supports_dry_run,
                requires_approval: spec.requires_approval,
            })
            .collect()
    }

    fn call_tool(
        ctx: InvocationContext,
        tool: String,
        input_json: String,
    ) -> Result<String, ToolError> {
        let sdk_ctx = SdkInvocationContext {
            trace_id: ctx.trace_id,
            span_id: ctx.span_id,
            session_id: ctx.session_id,
            agent_profile: ctx.agent_profile,
            dry_run: ctx.dry_run,
        };
        registry()
            .call(&sdk_ctx, &tool, &input_json)
            .map_err(|e| ToolError {
                code: e.code,
                message: e.message,
                retryable: e.retryable,
            })
    }
}

export!(AgyConnectComponent);
