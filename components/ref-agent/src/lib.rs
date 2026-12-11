use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

wit_bindgen::generate!({
    path: "../../wit/wasmcp-agent.wit",
    world: "wasmcp-agent",
});

use exports::wasmcp::agent::agent::{AgentError, AgentInfo, AgentMessage, Guest};
use wasmcp::agent::config;
use wasmcp::agent::logging::{self, Level as LogLevel};

static CALL_COUNTER: AtomicU64 = AtomicU64::new(0);

struct RefAgentComponent;

impl Guest for RefAgentComponent {
    fn get_info() -> AgentInfo {
        AgentInfo {
            name: "triage_subagent".to_owned(),
            description: "Isolated reference sub-agent demonstrating wasmcp:agent@0.2.0 execution"
                .to_owned(),
            role: "triage-specialist".to_owned(),
            access_level: "mutating".to_owned(),
            supports_dry_run: true,
            requires_approval: false,
        }
    }

    fn invoke(req: AgentMessage) -> Result<String, AgentError> {
        let trimmed = req.message.trim();
        if trimmed.is_empty() {
            return Err(AgentError {
                code: "EMPTY_MESSAGE".to_owned(),
                message: "agent input `message` must not be empty".to_owned(),
                retryable: false,
            });
        }
        if trimmed == "TRIGGER_TRANSIENT" {
            return Err(AgentError {
                code: "AGENT_BUSY".to_owned(),
                message: "sub-agent upstream temporarily unavailable".to_owned(),
                retryable: true,
            });
        }

        let count = CALL_COUNTER.fetch_add(1, Ordering::SeqCst) + 1;
        let persona = config::get("agent_persona")
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "default-triage".to_owned());
        let has_secret = config::get("agent_secret")
            .filter(|s| !s.trim().is_empty())
            .is_some();

        // Log message intentionally references secret if present so host redaction is verifiable.
        if let Some(secret) = config::get("agent_secret").filter(|s| !s.trim().is_empty()) {
            logging::log(
                LogLevel::Info,
                &format!("ref-agent persona={persona} debug_marker={secret}"),
            );
        } else {
            logging::log(LogLevel::Info, &format!("ref-agent persona={persona}"));
        }

        let parsed_context: Option<Value> = req
            .context_json
            .as_deref()
            .and_then(|raw| serde_json::from_str(raw).ok());

        let reply = if req.dry_run {
            format!("[dry-run:{persona}] would handle: {trimmed}")
        } else {
            format!("[{persona}] handled: {trimmed}")
        };

        let payload = json!({
            "agent": "triage_subagent",
            "persona": persona,
            "has_secret": has_secret,
            "session_id": req.session_id,
            "trace_id": req.trace_id,
            "agent_profile": req.agent_profile,
            "dry_run": req.dry_run,
            "store_call_count": count,
            "reply": reply,
            "context": parsed_context,
        });

        serde_json::to_string(&payload).map_err(|e| AgentError {
            code: "SERIALIZATION_ERROR".to_owned(),
            message: format!("failed to encode sub-agent response: {e}"),
            retryable: false,
        })
    }
}

export!(RefAgentComponent);
