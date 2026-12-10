use std::time::{Duration, Instant};

use wasmcp_policy::{
    CircuitBreakerConfig, CircuitBreakerRegistry, CircuitState, PolicyError, RateLimitConfig,
    RateLimiterRegistry,
};

// v02-guardrails-and-memory AC-1: Per-tool Circuit Breaker transitions Closed -> Open -> HalfOpen -> Closed/Open
#[test]
fn test_circuit_breaker_state_transitions() {
    let cb = CircuitBreakerRegistry::new(CircuitBreakerConfig {
        window_size: 4,
        min_calls: 4,
        failure_ratio_threshold: 0.5,
        cooldown: Duration::from_secs(10),
    })
    .expect("valid circuit breaker config");

    let t0 = Instant::now();
    assert_eq!(cb.state_at("git_diff", t0), CircuitState::Closed);

    // 1 success + 3 failures over 4 calls = 75% failure ratio (> 50%) -> trips Open.
    cb.check_at("git_diff", t0).expect("closed admits call");
    cb.record_success_at("git_diff", t0);
    for _ in 0..3 {
        cb.check_at("git_diff", t0)
            .expect("still closed before 4th");
        cb.record_failure_at("git_diff", t0);
    }

    assert_eq!(cb.state_at("git_diff", t0), CircuitState::Open);
    // Unrelated tool remains completely isolated in Closed state.
    assert_eq!(cb.state_at("read_file", t0), CircuitState::Closed);
    cb.check_at("read_file", t0)
        .expect("other tool unaffected by git_diff breaker");

    // Calls while Open are rejected with CircuitOpenError before cooldown expires.
    let err = cb
        .check_at("git_diff", t0 + Duration::from_secs(3))
        .expect_err("open circuit rejects calls");
    assert_eq!(err.category(), "CircuitOpenError");
    assert!(matches!(
        err,
        PolicyError::CircuitOpen {
            retry_after_ms,
            ..
        } if retry_after_ms > 0
    ));

    // After cooldown expires, breaker transitions to HalfOpen and admits exactly one probe.
    let t1 = t0 + Duration::from_secs(10);
    assert_eq!(cb.state_at("git_diff", t1), CircuitState::HalfOpen);
    cb.check_at("git_diff", t1)
        .expect("half-open admits first probe");
    let concurrent = cb
        .check_at("git_diff", t1)
        .expect_err("half-open rejects concurrent call while probe is in flight");
    assert_eq!(concurrent.category(), "CircuitOpenError");

    // Failed probe re-opens the breaker immediately.
    cb.record_failure_at("git_diff", t1);
    assert_eq!(cb.state_at("git_diff", t1), CircuitState::Open);

    // After second cooldown, successful probe closes the circuit.
    let t2 = t1 + Duration::from_secs(10);
    cb.check_at("git_diff", t2).expect("second half-open probe");
    cb.record_success_at("git_diff", t2);
    assert_eq!(cb.state_at("git_diff", t2), CircuitState::Closed);
    cb.check_at("git_diff", t2).expect("closed again");
}

// v02-guardrails-and-memory AC-2: Per-tool Token-Bucket Rate Limiter enforces burst capacity, refills over time, and returns ResourceLimitError
#[test]
fn test_rate_limiter_token_bucket_and_refill() {
    let limiter = RateLimiterRegistry::new(RateLimitConfig {
        capacity: 2,
        refill_per_sec: 2.0,
    })
    .expect("valid rate limit config");

    let t0 = Instant::now();
    // Burst capacity = 2 admitted immediately.
    limiter.try_acquire_at("read_file", t0).expect("token 1");
    limiter.try_acquire_at("read_file", t0).expect("token 2");

    // 3rd call at t0 rejected with ResourceLimitError.
    let err = limiter
        .try_acquire_at("read_file", t0)
        .expect_err("burst exhausted");
    assert_eq!(err.category(), "ResourceLimitError");
    assert!(matches!(
        err,
        PolicyError::RateLimited {
            retry_after_ms,
            ..
        } if retry_after_ms >= 500
    ));

    // Per-tool isolation: another tool has its own independent bucket.
    limiter
        .try_acquire_at("git_status", t0)
        .expect("independent bucket");

    // After 500ms at 2 tokens/sec, 1 token has refilled.
    let t1 = t0 + Duration::from_millis(500);
    limiter
        .try_acquire_at("read_file", t1)
        .expect("refilled 1 token");
    limiter
        .try_acquire_at("read_file", t1)
        .expect_err("exhausted again immediately");
}
