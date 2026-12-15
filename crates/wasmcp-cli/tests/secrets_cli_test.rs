//! `wasmcp secrets` and `secret:<name>` through the real binary (ADR 0007).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::OnceLock;

use tempfile::TempDir;
use wasmcp_secrets::{KeyMaterial, SecretStoreFile};

const KEY_ENV: &str = "WASMCP_SECRETS_KEY";
const VALUE: &str = "store-value-7f3a9c";

fn registry() -> TempDir {
    let dir = TempDir::new().expect("tempdir");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).expect("chmod");
    }
    dir
}

fn write_config(reg: &Path, text: &str) {
    let path = reg.join("config.toml");
    fs::write(&path, text).expect("config.toml");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("chmod");
    }
}

fn run_with(reg: &Path, args: &[&str], stdin: &str, key: Option<&str>) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_wasmcp"));
    cmd.arg("--registry")
        .arg(reg)
        .args(args)
        .env_remove(KEY_ENV)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(key) = key {
        cmd.env(KEY_ENV, key);
    }
    let mut child = cmd.spawn().expect("spawn wasmcp");
    // The process may refuse before it reads its input.
    let _ = child
        .stdin
        .take()
        .expect("stdin")
        .write_all(stdin.as_bytes());
    child.wait_with_output().expect("wait")
}

fn run(reg: &Path, args: &[&str], stdin: &str) -> Output {
    run_with(reg, args, stdin, None)
}

fn all_output(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn ok(out: &Output) -> String {
    let text = all_output(out);
    assert!(out.status.success(), "{text}");
    text
}

fn fails(out: &Output) -> String {
    let text = all_output(out);
    assert!(!out.status.success(), "{text}");
    text
}

/// Built once per test binary: a parallel build replaces the file while another test reads it.
fn fixture_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let target = root.join("target/wasm-fixtures");
        let built = Command::new("cargo")
            .args(["build", "--target", "wasm32-wasip2", "--manifest-path"])
            .arg(root.join("crates/wasmcp-runtime/tests/fixtures/test-tool/Cargo.toml"))
            .arg("--target-dir")
            .arg(&target)
            .output()
            .expect("build fixture");
        assert!(built.status.success());
        target.join("wasm32-wasip2/debug/wasmcp_test_tool.wasm")
    })
}

/// Installs the test fixture as `config-tool`; its tool `read_config` returns a config value.
fn install_config_tool(reg: &Path) {
    let manifest = reg.join("config-tool.toml");
    fs::write(
        &manifest,
        "id = \"config-tool\"\nversion = \"0.1.0\"\ncomponent = \"wasmcp_test_tool.wasm\"\n[config]\nrequired_keys = [\"api_token\"]\n",
    )
    .expect("manifest");
    ok(&run(
        reg,
        &[
            "install",
            fixture_wasm().to_str().expect("utf8"),
            "--manifest",
            manifest.to_str().expect("utf8"),
        ],
        "",
    ));
}

// encrypted-secret-store AC-3: init, set, list and rm work; values are never printed or stored in
// plaintext
#[test]
fn test_secrets_commands_never_show_values() {
    let reg = registry();
    let reg = reg.path();
    let init = ok(&run(reg, &["secrets", "init"], ""));
    assert!(init.contains("Back up the key file separately"), "{init}");
    let added = ok(&run(
        reg,
        &["secrets", "set", "b.key"],
        &format!("{VALUE}\n"),
    ));
    assert!(added.contains("added secret `b.key`"), "{added}");
    ok(&run(reg, &["secrets", "set", "a-key"], VALUE));
    let replaced = ok(&run(reg, &["secrets", "set", "a-key"], VALUE));
    assert!(replaced.contains("replaced"), "{replaced}");
    let list = ok(&run(reg, &["secrets", "list"], ""));
    assert_eq!(list, "a-key\nb.key\n");
    for text in [&init, &added, &replaced, &list] {
        assert!(!text.contains(VALUE), "{text}");
    }
    let store = fs::read(reg.join("secrets.wcfg")).expect("store");
    for needle in [VALUE, "a-key", "b.key"] {
        assert!(!store.windows(needle.len()).any(|w| w == needle.as_bytes()));
    }
    ok(&run(reg, &["secrets", "rm", "b.key"], ""));
    assert_eq!(ok(&run(reg, &["secrets", "list"], "")), "a-key\n");
    assert!(fails(&run(reg, &["secrets", "rm", "b.key"], "")).contains("unknown secret"));
}

// encrypted-secret-store AC-3: there is no value argument, and a refused value is not echoed
#[test]
fn test_secrets_set_refuses_value_argument_and_bad_input() {
    let reg = registry();
    let reg = reg.path();
    assert!(fails(&run(reg, &["secrets", "set", "x"], VALUE)).contains("secrets init"));
    ok(&run(reg, &["secrets", "init"], ""));
    fails(&run(reg, &["secrets", "set", "x", "value-as-argument"], ""));
    assert!(fails(&run(reg, &["secrets", "set", "bad name"], VALUE)).contains("secret name"));
    assert!(fails(&run(reg, &["secrets", "set", "x"], "abc\n")).contains("at least 4"));
    let long = "q".repeat(64 * 1024 + 1);
    assert!(fails(&run(reg, &["secrets", "set", "x"], &long)).contains("64 KiB"));
    ok(&run(
        reg,
        &["secrets", "set", "x"],
        &format!("{}\r\n", &long[1..]),
    ));
    let nested = fails(&run(reg, &["secrets", "set", "x"], "secret:other-name"));
    assert!(!nested.contains("other-name"), "{nested}");
}

// encrypted-secret-store AC-3: `init` overwrites neither a store nor a key file
#[test]
fn test_secrets_init_never_overwrites() {
    let reg = registry();
    let reg = reg.path();
    ok(&run(reg, &["secrets", "init"], ""));
    let read = || {
        (
            fs::read(reg.join("secrets.wcfg")).expect("store"),
            fs::read(reg.join("secrets.key")).expect("key"),
        )
    };
    let before = read();
    assert!(fails(&run(reg, &["secrets", "init"], "")).contains("already exists"));
    assert_eq!(before, read());
    fs::remove_file(reg.join("secrets.wcfg")).expect("remove");
    assert!(fails(&run(reg, &["secrets", "init"], "")).contains("secrets.key"));
    assert!(!reg.join("secrets.wcfg").exists());
    assert_eq!(before.1, fs::read(reg.join("secrets.key")).expect("key"));
}

// encrypted-secret-store AC-2: environment before key file; a present but unusable source is an
// error; without a terminal nothing is prompted
#[test]
fn test_master_key_sources() {
    let reg = registry();
    let reg = reg.path();
    let (key, other) = ("11".repeat(32), "22".repeat(32));
    ok(&run_with(reg, &["secrets", "init"], "", Some(&key)));
    assert!(!reg.join("secrets.key").exists());
    ok(&run_with(reg, &["secrets", "set", "x"], VALUE, Some(&key)));
    assert!(fails(&run(reg, &["secrets", "list"], "")).contains(KEY_ENV));

    let key_file = reg.join("secrets.key");
    fs::write(&key_file, &key).expect("key file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&key_file, fs::Permissions::from_mode(0o644)).expect("chmod");
        assert!(fails(&run(reg, &["secrets", "list"], "")).contains("chmod 600"));
        fs::set_permissions(&key_file, fs::Permissions::from_mode(0o600)).expect("chmod");
    }
    assert_eq!(ok(&run(reg, &["secrets", "list"], "")), "x\n");
    for (wrong, expected) in [
        (other.as_str(), "wrong key"),
        ("", "64 hex"),
        ("zz-not-hex", "64 hex"),
    ] {
        let err = fails(&run_with(reg, &["secrets", "list"], "", Some(wrong)));
        assert!(err.contains(expected), "{err}");
        assert!(
            !err.contains("zz-not-hex") && !err.contains(&other),
            "{err}"
        );
    }

    write_config(reg, "[secrets]\nkey_file = \"/nonexistent/wasmcp.key\"\n");
    let err = fails(&run(reg, &["secrets", "list"], ""));
    assert!(err.contains("/nonexistent/wasmcp.key"), "{err}");

    let fresh = registry();
    let err = fails(&run(fresh.path(), &["secrets", "init", "--passphrase"], ""));
    assert!(err.contains("terminal"), "{err}");
    assert!(!fresh.path().join("secrets.wcfg").exists());
}

// encrypted-secret-store AC-2: a passphrase store is never unlocked or prompted for without a
// terminal, and a present key is a mismatch, not a reason to ask
#[test]
fn test_passphrase_store_without_terminal() {
    let reg = registry();
    let reg = reg.path();
    let passphrase = "correct horse battery".to_owned();
    let key = KeyMaterial::from_passphrase(passphrase.clone().into()).expect("key");
    SecretStoreFile::new(reg.join("secrets.wcfg"))
        .create(&key, None)
        .expect("store");
    write_config(
        reg,
        "[components.config-tool]\napi_token = \"secret:demo\"\n",
    );
    for args in [
        &["secrets", "list"][..],
        &["secrets", "set", "x"],
        &["serve"],
        &["doctor"],
    ] {
        let out = run(reg, args, &format!("{passphrase}\n"));
        let err = fails(&out);
        assert!(err.contains("only be entered on a terminal"), "{err}");
        assert!(!String::from_utf8_lossy(&out.stdout).contains("Passphrase"));
    }
    let raw = "11".repeat(32);
    let err = fails(&run_with(reg, &["secrets", "list"], "", Some(&raw)));
    assert!(err.contains("protected by a passphrase"), "{err}");
    fs::write(reg.join("secrets.key"), &raw).expect("key file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(reg.join("secrets.key"), fs::Permissions::from_mode(0o600))
            .expect("chmod");
    }
    let err = fails(&run(reg, &["secrets", "list"], ""));
    assert!(err.contains("protected by a passphrase"), "{err}");
}

// encrypted-secret-store AC-4: a component receives the resolved value; unresolvable references
// stop every command that needs them and name the field
#[test]
fn test_reference_reaches_component_or_stops_start() {
    let reg = registry();
    let reg = reg.path();
    install_config_tool(reg);
    let call: &[&str] = &["call", "read_config", "--input", r#"{"key":"api_token"}"#];
    // No reference, no store needed.
    write_config(
        reg,
        "[components.config-tool]\napi_token = \"plain-value\"\n",
    );
    assert!(ok(&run(reg, call, "")).contains("plain-value"));

    write_config(
        reg,
        "[components.config-tool]\napi_token = \"secret:demo\"\n",
    );
    for args in [call, &["serve"], &["list"], &["doctor"]] {
        let err = fails(&run(reg, args, ""));
        assert!(err.contains("components.config-tool.api_token"), "{err}");
        assert!(err.contains("secrets init"), "{err}");
    }
    ok(&run(reg, &["secrets", "init"], ""));
    for args in [call, &["serve"], &["list"], &["doctor"]] {
        let err = fails(&run(reg, args, ""));
        assert!(err.contains("components.config-tool.api_token"), "{err}");
        assert!(err.contains("secrets set"), "{err}");
    }
    ok(&run(reg, &["secrets", "set", "demo"], VALUE));
    let out = run(reg, call, "");
    ok(&out);
    assert!(String::from_utf8_lossy(&out.stdout).contains(VALUE));
    ok(&run(reg, &["list"], ""));
    ok(&run(reg, &["serve"], ""));
}

// encrypted-secret-store AC-6: no telemetry line shows the resolved value
#[test]
fn test_resolved_value_is_redacted_in_telemetry() {
    let reg = registry();
    let reg = reg.path();
    install_config_tool(reg);
    ok(&run(reg, &["secrets", "init"], ""));
    ok(&run(reg, &["secrets", "set", "demo"], VALUE));
    // The bridge name ends up in host events outside of any tool call, where only the
    // process-wide redactor applies.
    write_config(
        reg,
        &format!(
            "[components.config-tool]\napi_token = \"secret:demo\"\n[legacy_stdio.\"x-{VALUE}\"]\ncommand = \"/nonexistent/bridge\"\n"
        ),
    );
    let out = run(
        reg,
        &["call", "read_config", "--input", r#"{"key":"api_token"}"#],
        "",
    );
    ok(&out);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("x-[REDACTED]"), "{stderr}");
    assert!(!stderr.contains(VALUE), "{stderr}");
}

// encrypted-secret-store AC-8: doctor reports resolved references and loose permissions
#[cfg(unix)]
#[test]
fn test_doctor_checks_references_and_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let reg = registry();
    let reg = reg.path();
    install_config_tool(reg);
    ok(&run(reg, &["secrets", "init"], ""));
    ok(&run(reg, &["secrets", "set", "demo"], VALUE));
    write_config(
        reg,
        "[components.config-tool]\napi_token = \"secret:demo\"\n",
    );
    let text = ok(&run(reg, &["doctor"], ""));
    assert!(
        text.contains("secrets:  ok (1 references resolved)"),
        "{text}"
    );
    assert!(!text.contains(VALUE), "{text}");
    for name in ["secrets.wcfg", "secrets.key"] {
        let path = reg.join(name);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("chmod");
        let text = fails(&run(reg, &["doctor"], ""));
        assert!(text.contains(name) && text.contains("chmod 600"), "{text}");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("chmod");
    }
    // A key file elsewhere is checked too, even if nothing refers to a secret yet.
    let elsewhere = reg.join("state/other.key");
    fs::copy(reg.join("secrets.key"), &elsewhere).expect("copy");
    fs::set_permissions(&elsewhere, fs::Permissions::from_mode(0o644)).expect("chmod");
    write_config(
        reg,
        &format!(
            "[secrets]\nkey_file = \"{}\"\n[components.config-tool]\napi_token = \"plain\"\n",
            elsewhere.display()
        ),
    );
    let text = fails(&run(reg, &["doctor"], ""));
    assert!(text.contains("other.key"), "{text}");
}
