use std::process::Command;

#[test]
fn binary_reports_version() {
    let output = Command::new(env!("CARGO_BIN_EXE_wasmcp"))
        .arg("--version")
        .output()
        .expect("failed to execute wasmcp binary");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.starts_with("wasmcp "));
    assert!(output.stderr.is_empty());
}
