use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::PolicyError;

/// Circuit breaker state machine (`Closed -> Open -> HalfOpen`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CircuitState {
    Closed,
    Open,
    HalfOpen,
}

/// Sliding-window circuit breaker configuration (`docs/requirements.md` §12.2).
#[derive(Debug, Clone, PartialEq)]
pub struct CircuitBreakerConfig {
    /// Maximum number of recent execution outcomes kept in the sliding window.
    pub window_size: usize,
    /// Minimum number of recorded calls in the window before tripping is evaluated.
    pub min_calls: usize,
    /// Failure ratio threshold in `(0.0, 1.0)` (trips when `failures / calls > threshold`).
    pub failure_ratio_threshold: f64,
    /// Duration the breaker remains `Open` before permitting a single `HalfOpen` probe.
    pub cooldown: Duration,
}

impl Default for CircuitBreakerConfig {
    fn default() -> Self {
        Self {
            window_size: 10,
            min_calls: 5,
            failure_ratio_threshold: 0.5,
            cooldown: Duration::from_secs(30),
        }
    }
}

impl CircuitBreakerConfig {
    /// Validates configuration invariants.
    pub fn validate(&self) -> Result<(), PolicyError> {
        if self.window_size == 0 || self.min_calls == 0 || self.min_calls > self.window_size {
            return Err(PolicyError::Manifest(
                "circuit breaker requires `1 <= min_calls <= window_size`".to_owned(),
            ));
        }
        if !self.failure_ratio_threshold.is_finite()
            || self.failure_ratio_threshold <= 0.0
            || self.failure_ratio_threshold >= 1.0
        {
            return Err(PolicyError::Manifest(
                "circuit breaker `failure_ratio_threshold` must be in (0.0, 1.0)".to_owned(),
            ));
        }
        if self.cooldown.is_zero() {
            return Err(PolicyError::Manifest(
                "circuit breaker `cooldown` must be greater than zero".to_owned(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug)]
enum InternalState {
    Closed,
    Open { opened_at: Instant },
    HalfOpen { probe_in_flight: bool },
}

#[derive(Debug)]
struct ToolCircuit {
    state: InternalState,
    /// Sliding window of recent outcomes (`true` = failure, `false` = success).
    window: VecDeque<bool>,
}

impl ToolCircuit {
    fn new(capacity: usize) -> Self {
        Self {
            state: InternalState::Closed,
            window: VecDeque::with_capacity(capacity),
        }
    }

    fn push_outcome(&mut self, failed: bool, window_size: usize) {
        if self.window.len() >= window_size {
            self.window.pop_front();
        }
        self.window.push_back(failed);
    }

    fn failure_ratio(&self) -> f64 {
        if self.window.is_empty() {
            return 0.0;
        }
        let failures = self.window.iter().filter(|&&f| f).count();
        failures as f64 / self.window.len() as f64
    }
}

/// Thread-safe per-tool circuit breaker registry.
#[derive(Debug)]
pub struct CircuitBreakerRegistry {
    config: CircuitBreakerConfig,
    circuits: Mutex<HashMap<String, ToolCircuit>>,
}

impl CircuitBreakerRegistry {
    /// Creates a new per-tool circuit breaker registry with validated configuration.
    pub fn new(config: CircuitBreakerConfig) -> Result<Self, PolicyError> {
        config.validate()?;
        Ok(Self {
            config,
            circuits: Mutex::new(HashMap::new()),
        })
    }

    /// Checks whether a tool invocation is permitted right now.
    pub fn check(&self, tool: &str) -> Result<(), PolicyError> {
        self.check_at(tool, Instant::now())
    }

    /// Deterministic clock variant of [`Self::check`] for testing and controlled scheduling.
    pub fn check_at(&self, tool: &str, now: Instant) -> Result<(), PolicyError> {
        let mut guard = self
            .circuits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard
            .entry(tool.to_owned())
            .or_insert_with(|| ToolCircuit::new(self.config.window_size));

        match entry.state {
            InternalState::Closed => Ok(()),
            InternalState::Open { opened_at } => {
                let elapsed = now.saturating_duration_since(opened_at);
                if elapsed >= self.config.cooldown {
                    entry.state = InternalState::HalfOpen {
                        probe_in_flight: true,
                    };
                    Ok(())
                } else {
                    let remaining = self.config.cooldown.saturating_sub(elapsed);
                    let retry_after_ms = remaining.as_millis().max(1) as u64;
                    Err(PolicyError::CircuitOpen {
                        tool: tool.to_owned(),
                        retry_after_ms,
                    })
                }
            }
            InternalState::HalfOpen { probe_in_flight } => {
                if probe_in_flight {
                    Err(PolicyError::CircuitOpen {
                        tool: tool.to_owned(),
                        retry_after_ms: self.config.cooldown.as_millis().max(1) as u64,
                    })
                } else {
                    entry.state = InternalState::HalfOpen {
                        probe_in_flight: true,
                    };
                    Ok(())
                }
            }
        }
    }

    /// Records a successful tool execution for `tool`.
    pub fn record_success(&self, tool: &str) {
        self.record_success_at(tool, Instant::now());
    }

    /// Deterministic clock variant of [`Self::record_success`].
    pub fn record_success_at(&self, tool: &str, _now: Instant) {
        let mut guard = self
            .circuits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard
            .entry(tool.to_owned())
            .or_insert_with(|| ToolCircuit::new(self.config.window_size));

        match entry.state {
            InternalState::HalfOpen { .. } => {
                entry.state = InternalState::Closed;
                entry.window.clear();
                entry.push_outcome(false, self.config.window_size);
            }
            InternalState::Closed => {
                entry.push_outcome(false, self.config.window_size);
            }
            InternalState::Open { .. } => {}
        }
    }

    /// Records a runtime or retryable execution failure for `tool`.
    pub fn record_failure(&self, tool: &str) {
        self.record_failure_at(tool, Instant::now());
    }

    /// Deterministic clock variant of [`Self::record_failure`].
    pub fn record_failure_at(&self, tool: &str, now: Instant) {
        let mut guard = self
            .circuits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard
            .entry(tool.to_owned())
            .or_insert_with(|| ToolCircuit::new(self.config.window_size));

        match entry.state {
            InternalState::HalfOpen { .. } => {
                entry.state = InternalState::Open { opened_at: now };
                entry.window.clear();
            }
            InternalState::Closed => {
                entry.push_outcome(true, self.config.window_size);
                if entry.window.len() >= self.config.min_calls
                    && entry.failure_ratio() > self.config.failure_ratio_threshold
                {
                    entry.state = InternalState::Open { opened_at: now };
                    entry.window.clear();
                }
            }
            InternalState::Open { .. } => {
                entry.state = InternalState::Open { opened_at: now };
            }
        }
    }

    /// Releases a `HalfOpen` probe slot without recording success or failure (for example,
    /// when an invocation is rejected by validation/HITL or cancelled before reaching runtime).
    pub fn cancel_probe(&self, tool: &str) {
        let mut guard = self
            .circuits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = guard.get_mut(tool)
            && matches!(
                entry.state,
                InternalState::HalfOpen {
                    probe_in_flight: true
                }
            )
        {
            entry.state = InternalState::HalfOpen {
                probe_in_flight: false,
            };
        }
    }

    /// Returns the current circuit state for `tool` (defaults to `Closed`).
    #[must_use]
    pub fn state(&self, tool: &str) -> CircuitState {
        self.state_at(tool, Instant::now())
    }

    /// Deterministic clock variant of [`Self::state`].
    #[must_use]
    pub fn state_at(&self, tool: &str, now: Instant) -> CircuitState {
        let guard = self
            .circuits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = guard.get(tool) else {
            return CircuitState::Closed;
        };
        match entry.state {
            InternalState::Closed => CircuitState::Closed,
            InternalState::HalfOpen { .. } => CircuitState::HalfOpen,
            InternalState::Open { opened_at } => {
                if now.saturating_duration_since(opened_at) >= self.config.cooldown {
                    CircuitState::HalfOpen
                } else {
                    CircuitState::Open
                }
            }
        }
    }
}
