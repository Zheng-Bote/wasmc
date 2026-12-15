use std::time::{Duration, UNIX_EPOCH};

use wasmcp_telemetry::{
    BufferSink, EventType, LogLevel, REDACTED, Redactor, SCHEMA_VERSION, TelemetryEvent,
    TelemetrySink, WriterSink, format_utc_rfc3339,
};

// mvp-wit-and-runtime AC-9: emit compact SemVer JSON telemetry and redact secrets/tokens
#[test]
fn test_telemetry_emits_semver_json_and_redacts_secrets() {
    let mut redactor = Redactor::new();
    redactor.register_secret("super-secret-db-pass-999");

    let sink = WriterSink::new(Vec::<u8>::new(), redactor);
    let mut event = TelemetryEvent::new(
        LogLevel::Info,
        EventType::ToolComplete,
        "4bf92f3577b34da6a3ce929d0e0e4736",
        "00f067aa0ba902b7",
        "ok",
    );
    event.component = Some("git".to_owned());
    event.tool = Some("git_status".to_owned());
    event.duration_ms = Some(14);
    event.fuel_consumed = Some(42_810);
    event.message = Some(
        "auth=Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig key=sk-live1234567890abcdef db=super-secret-db-pass-999 password=my_plain_pass"
            .to_owned(),
    );

    sink.emit(&event);

    let raw = String::from_utf8(sink.into_inner()).expect("valid utf8");
    let lines: Vec<&str> = raw.lines().collect();
    assert_eq!(lines.len(), 1, "must emit single compact JSON line");

    let parsed: serde_json::Value = serde_json::from_str(lines[0]).expect("valid json");
    assert_eq!(parsed["schema_version"], SCHEMA_VERSION);
    assert_eq!(parsed["level"], "INFO");
    assert_eq!(parsed["event_type"], "tool.complete");
    assert_eq!(parsed["trace_id"], "4bf92f3577b34da6a3ce929d0e0e4736");
    assert_eq!(parsed["span_id"], "00f067aa0ba902b7");
    assert_eq!(parsed["component"], "git");
    assert_eq!(parsed["tool"], "git_status");
    assert_eq!(parsed["duration_ms"], 14);
    assert_eq!(parsed["fuel_consumed"], 42_810);
    assert_eq!(parsed["status"], "ok");

    let msg = parsed["message"].as_str().expect("message present");
    assert!(!msg.contains("eyJhbGciOiJIUzI1NiJ9"));
    assert!(!msg.contains("sk-live1234567890abcdef"));
    assert!(!msg.contains("super-secret-db-pass-999"));
    assert!(!msg.contains("my_plain_pass"));
    assert!(msg.contains(REDACTED));
}

// mvp-wit-and-runtime AC-9: BufferSink applies invocation-scoped redactor and preserves RFC3339 timestamps
#[test]
fn test_buffer_sink_and_rfc3339_formatting() {
    assert_eq!(format_utc_rfc3339(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
    // 2024-02-29T12:34:56.789Z (leap day)
    let leap_day = UNIX_EPOCH + Duration::from_millis(1_709_210_096_789);
    assert_eq!(format_utc_rfc3339(leap_day), "2024-02-29T12:34:56.789Z");

    let sink = BufferSink::new();
    let redactor = Redactor::with_secrets(["top-secret-api-key"]);
    let mut event = TelemetryEvent::new(
        LogLevel::Warn,
        EventType::ErrorOccurred,
        "trace-1",
        "span-1",
        "error",
    );
    event.message = Some("failed with token top-secret-api-key".to_owned());
    sink.emit_with_redactor(&event, &redactor);

    let events = sink.events();
    assert_eq!(events.len(), 1);
    let msg = events[0].message.as_deref().unwrap_or_default();
    assert!(!msg.contains("top-secret-api-key"));
    assert!(msg.contains(REDACTED));
}

// encrypted-secret-store AC-6: `Debug` of a secret and of the redactor shows no value, and the redactor still replaces it
#[test]
fn test_secret_string_and_redactor_debug_show_no_value() {
    let secret = wasmcp_telemetry::SecretString::from("sealed-value-1");
    assert_eq!(&*secret, "sealed-value-1");
    let redactor = Redactor::with_secrets([secret.clone()]);
    let shown = format!("{secret:?} {redactor:?}");
    assert!(shown.contains("[REDACTED]"), "{shown}");
    assert!(!shown.contains("sealed-value-1"), "{shown}");
    assert_eq!(redactor.redact_str("a sealed-value-1 b"), "a [REDACTED] b");
}
