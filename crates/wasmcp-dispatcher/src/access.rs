//! Access levels of tools of other servers: a server may raise them, only the operator may
//! lower them (ADR 0017).

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use wasmcp_runtime::AccessLevel;
use wasmcp_telemetry::{EventType, LogLevel, Redactor, TelemetryEvent, TelemetrySink};

use crate::random_hex;

/// How many names a notice lists, and how many characters of each. The names come from a server
/// that is not trusted.
const MAX_NAMES: usize = 100;
const MAX_NAME_CHARS: usize = 64;

/// What MCP tool annotations say about the access level.
pub(crate) fn claimed_by_annotations(annotations: Option<&Value>) -> AccessLevel {
    let hint = |name: &str| annotations.is_some_and(|a| a[name] == true);
    if hint("destructiveHint") {
        AccessLevel::Destructive
    } else if hint("readOnlyHint") {
        AccessLevel::ReadOnly
    } else {
        AccessLevel::Mutating
    }
}

/// What the tags of an A2A skill say about the access level; the highest one counts.
pub(crate) fn claimed_by_tags(tags: &[String]) -> AccessLevel {
    tags.iter()
        .filter_map(|tag| match tag.trim().to_ascii_lowercase().as_str() {
            "destructive" => Some(AccessLevel::Destructive),
            "mutating" => Some(AccessLevel::Mutating),
            "read_only" | "read-only" | "readonly" => Some(AccessLevel::ReadOnly),
            _ => None,
        })
        .max()
        .unwrap_or(AccessLevel::Mutating)
}

/// Applies the settings of the operator to the tools of one server and notes what the operator should know.
pub(crate) struct AccessReview<'a> {
    trusted: bool,
    levels: &'a BTreeMap<String, AccessLevel>,
    ignored: BTreeSet<String>,
    unmatched: BTreeSet<&'a str>,
}

impl<'a> AccessReview<'a> {
    pub(crate) fn new(trusted: bool, levels: &'a BTreeMap<String, AccessLevel>) -> Self {
        Self {
            trusted,
            levels,
            ignored: BTreeSet::new(),
            unmatched: levels.keys().map(String::as_str).collect(),
        }
    }

    /// Notes that the server offers `tool`, also if it is left out for another reason.
    pub(crate) fn offered(&mut self, tool: &str) {
        self.unmatched.remove(tool);
    }

    /// The level of `tool`, for which the server claims `claimed`.
    pub(crate) fn level(&mut self, tool: &str, claimed: AccessLevel) -> AccessLevel {
        self.offered(tool);
        if let Some(level) = self.levels.get(tool) {
            *level
        } else if self.trusted || claimed > AccessLevel::ReadOnly {
            claimed
        } else {
            self.ignored.insert(tool.to_owned());
            AccessLevel::Mutating
        }
    }

    pub(crate) fn finish(self) -> AccessNotices {
        AccessNotices {
            ignored: self.ignored.into_iter().collect(),
            unmatched: self.unmatched.into_iter().map(str::to_owned).collect(),
        }
    }
}

/// Result of an [`AccessReview`] for the telemetry.
#[derive(Debug, Clone, Default)]
pub struct AccessNotices {
    /// Tools that count as `mutating` although the server calls them read-only.
    pub ignored: Vec<String>,
    /// Entries in `access_levels` that match no tool of the server.
    pub unmatched: Vec<String>,
}

impl AccessNotices {
    /// Emits one event per kind of notice, so that many tools do not flood the log.
    pub(crate) fn report(
        &self,
        telemetry: &dyn TelemetrySink,
        component: &str,
        redactor: &Redactor,
    ) {
        for (status, names, text) in [
            (
                "access_claims_ignored",
                &self.ignored,
                "the server calls these tools read-only, but they count as mutating; \
                 set `trust_annotations` or `access_levels` to change that",
            ),
            (
                "access_levels_unmatched",
                &self.unmatched,
                "`access_levels` names tools that the server does not offer",
            ),
        ] {
            if names.is_empty() {
                continue;
            }
            let mut event = TelemetryEvent::new(
                LogLevel::Warn,
                EventType::ErrorOccurred,
                random_hex(16),
                random_hex(8),
                status,
            );
            event.component = Some(component.to_owned());
            event.message = Some(format!("{text}: {}", list(names)));
            telemetry.emit_with_redactor(&event, redactor);
        }
    }
}

fn list(names: &[String]) -> String {
    let mut shown: Vec<String> = names
        .iter()
        .take(MAX_NAMES)
        .map(|name| {
            // Escapes control characters, so a name cannot change how the log is displayed.
            let short: String = name.chars().take(MAX_NAME_CHARS).collect();
            let cut = if short.len() < name.len() { "…" } else { "" };
            format!("{short:?}{cut}")
        })
        .collect();
    if names.len() > MAX_NAMES {
        shown.push(format!("and {} more", names.len() - MAX_NAMES));
    }
    shown.join(", ")
}
