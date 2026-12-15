use std::fmt;

use crate::manifest::{Permissions, PostgresMode, SqliteMode};

/// What a component may do at most, derived from its declared permissions. The class is shown to
/// the operator and enforces nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RiskClass {
    L0,
    L1,
    L2,
    L3,
    L4,
}

impl RiskClass {
    /// Returns the short name, such as `L2`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::L0 => "L0",
            Self::L1 => "L1",
            Self::L2 => "L2",
            Self::L3 => "L3",
            Self::L4 => "L4",
        }
    }

    /// Returns a short explanation for operators.
    #[must_use]
    pub fn meaning(self) -> &'static str {
        match self {
            Self::L0 => "isolated",
            Self::L1 => "reads local data",
            Self::L2 => "changes data or uses the network",
            Self::L3 => "can pass local data on",
            Self::L4 => "runs outside the sandbox",
        }
    }
}

/// The risk class of a component and the permissions that lead to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RiskAssessment {
    pub class: RiskClass,
    pub reasons: Vec<String>,
}

impl RiskAssessment {
    /// Assesses declared permissions. The highest class of all reasons applies.
    #[must_use]
    pub fn of(permissions: &Permissions) -> Self {
        let mut found = Vec::new();
        let fs = &permissions.filesystem;
        if !fs.read.is_empty() {
            let reason = format!("filesystem read: {}", fs.read.join(", "));
            found.push((RiskClass::L1, reason));
        }
        if !fs.write.is_empty() {
            let reason = format!("filesystem write: {}", fs.write.join(", "));
            found.push((RiskClass::L2, reason));
        }
        for db in &permissions.sqlite.databases {
            found.push(match db.mode {
                SqliteMode::ReadOnly => (RiskClass::L1, format!("sqlite read: {}", db.alias)),
                SqliteMode::ReadWrite => (RiskClass::L2, format!("sqlite write: {}", db.alias)),
            });
        }
        for db in &permissions.postgres.databases {
            found.push(match db.mode {
                PostgresMode::ReadOnly => (RiskClass::L1, format!("postgres read: {}", db.alias)),
                PostgresMode::ReadWrite => (RiskClass::L2, format!("postgres write: {}", db.alias)),
            });
        }
        // Private state is left out here: it holds only what the component stored itself.
        let local_data = !found.is_empty();
        if permissions.state.enabled {
            found.push((RiskClass::L1, "private persistent state".to_owned()));
        }
        let outbound = &permissions.network.outbound;
        if !outbound.is_empty() {
            let reason = format!("outbound network: {}", outbound.join(", "));
            found.push((RiskClass::L2, reason));
            if local_data {
                let reason = "local data together with outbound network".to_owned();
                found.push((RiskClass::L3, reason));
            }
        }
        if permissions.process.execute {
            found.push((RiskClass::L4, "process execution".to_owned()));
        }
        Self {
            class: found.iter().map(|f| f.0).max().unwrap_or(RiskClass::L0),
            reasons: found.into_iter().map(|f| f.1).collect(),
        }
    }
}

impl fmt::Display for RiskAssessment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.class.as_str(), self.class.meaning())?;
        if !self.reasons.is_empty() {
            // The texts come from the manifest and must not control the terminal.
            write!(f, ": {}", self.reasons.join("; ").escape_debug())?;
        }
        Ok(())
    }
}
