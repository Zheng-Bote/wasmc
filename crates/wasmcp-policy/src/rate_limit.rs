use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

use crate::error::PolicyError;

/// Per-tool token-bucket rate limiter configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct RateLimitConfig {
    /// Maximum burst tokens available per tool.
    pub capacity: u32,
    /// Steady-state token refill rate (tokens per second).
    pub refill_per_sec: f64,
}

impl RateLimitConfig {
    /// Validates rate limiter configuration invariants.
    pub fn validate(&self) -> Result<(), PolicyError> {
        if self.capacity == 0 {
            return Err(PolicyError::Manifest(
                "rate limiter `capacity` must be at least 1".to_owned(),
            ));
        }
        if !self.refill_per_sec.is_finite() || self.refill_per_sec <= 0.0 {
            return Err(PolicyError::Manifest(
                "rate limiter `refill_per_sec` must be a positive finite number".to_owned(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug)]
struct TokenBucket {
    tokens: f64,
    last_refill: Instant,
}

/// Thread-safe per-tool token-bucket rate limiter registry.
#[derive(Debug)]
pub struct RateLimiterRegistry {
    config: RateLimitConfig,
    buckets: Mutex<HashMap<String, TokenBucket>>,
}

impl RateLimiterRegistry {
    /// Creates a new per-tool rate limiter registry with validated configuration.
    pub fn new(config: RateLimitConfig) -> Result<Self, PolicyError> {
        config.validate()?;
        Ok(Self {
            config,
            buckets: Mutex::new(HashMap::new()),
        })
    }

    /// Attempts to consume one token for `tool` at the current wall clock.
    pub fn try_acquire(&self, tool: &str) -> Result<(), PolicyError> {
        self.try_acquire_at(tool, Instant::now())
    }

    /// Deterministic clock variant of [`Self::try_acquire`].
    pub fn try_acquire_at(&self, tool: &str, now: Instant) -> Result<(), PolicyError> {
        let mut guard = self
            .buckets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let max_tokens = f64::from(self.config.capacity);
        let bucket = guard.entry(tool.to_owned()).or_insert_with(|| TokenBucket {
            tokens: max_tokens,
            last_refill: now,
        });

        let elapsed = now
            .saturating_duration_since(bucket.last_refill)
            .as_secs_f64();
        if elapsed > 0.0 {
            bucket.tokens = (bucket.tokens + elapsed * self.config.refill_per_sec).min(max_tokens);
            bucket.last_refill = now;
        }

        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            Ok(())
        } else {
            let deficit = 1.0 - bucket.tokens;
            let retry_after_ms = ((deficit / self.config.refill_per_sec) * 1000.0)
                .ceil()
                .max(1.0) as u64;
            Err(PolicyError::RateLimited {
                tool: tool.to_owned(),
                retry_after_ms,
            })
        }
    }
}
