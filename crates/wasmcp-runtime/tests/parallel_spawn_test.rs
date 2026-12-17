//! Starting several child processes at once must not hang (issue #125).
#![cfg(unix)]

use std::process::Stdio;
use std::sync::{Arc, Barrier, mpsc};
use std::time::Duration;

use tokio::process::Command;
use wasmcp_runtime::process;

const THREADS: usize = 8;
const ROUNDS: usize = 500;

// parallel-spawn-hang AC-2: STDIO servers and programs of components start through the same function, which never hangs
#[test]
fn test_shared_start_never_hangs() {
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let barrier = Arc::new(Barrier::new(THREADS));
    let (report, rounds) = mpsc::channel();
    // A hanging start blocks its thread for good, so the time limit is checked from this one.
    for thread in 0..THREADS {
        let (barrier, report) = (Arc::clone(&barrier), report.clone());
        let handle = runtime.handle().clone();
        std::thread::spawn(move || {
            for _ in 0..ROUNDS {
                // Half like an STDIO server without a path, half like a program of a component.
                let mut command = if thread % 2 == 0 {
                    Command::new("cat")
                } else {
                    let mut command = Command::new("/bin/cat");
                    command.process_group(0);
                    command
                };
                command
                    .env_clear()
                    .env("PATH", "/bin:/usr/bin")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .kill_on_drop(true);
                barrier.wait();
                let child = handle
                    .block_on(process::spawn(&mut command))
                    .expect("start");
                // Every process lives until all of this round have started.
                barrier.wait();
                {
                    // Ending a process needs the runtime.
                    let _runtime = handle.enter();
                    drop(child);
                }
                report.send(()).expect("report");
            }
        });
    }
    for done in 0..THREADS * ROUNDS {
        let result = rounds.recv_timeout(Duration::from_secs(30));
        assert_eq!(result, Ok(()), "hangs after {done} starts");
    }
}

// parallel-spawn-hang AC-2: no other place of the host starts a process; Clippy knows only the functions of Tokio
#[test]
fn test_no_start_bypasses_the_lock() {
    let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut folders = vec![crates.clone()];
    let mut users = Vec::new();
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).expect("folder") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                // Tests start programs of their own, one after another.
                if !path.ends_with("tests") && !path.ends_with("target") {
                    folders.push(path);
                }
                continue;
            }
            let name = path
                .strip_prefix(&crates)
                .expect("prefix")
                .to_string_lossy();
            // The common start itself.
            if path.extension().is_none_or(|e| e != "rs") || name == "wasmcp-runtime/src/process.rs"
            {
                continue;
            }
            let text = std::fs::read_to_string(&path).expect("source");
            assert!(!text.contains("disallowed_methods"), "{name}");
            for line in text.lines().filter(|line| line.contains("std::process")) {
                let hidden = line.contains("Command") || line.contains(" as ");
                assert!(!hidden, "{name}: {line}");
            }
            if text.contains("Command::new") {
                assert!(text.contains("process::spawn(&mut "), "{name}");
                users.push(name.into_owned());
            }
        }
    }
    users.sort();
    assert_eq!(
        users,
        [
            "wasmcp-dispatcher/src/legacy_stdio.rs",
            "wasmcp-runtime/src/program.rs"
        ]
    );
}

// parallel-spawn-hang AC-4: changelog and arc42 describe the fix
#[test]
fn test_docs_describe_the_fix() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for (file, text) in [
        (
            "CHANGELOG.md",
            "Child processes now start one after another",
        ),
        ("docs/arc42.md", "wasmcp_runtime::process::spawn"),
    ] {
        let content = std::fs::read_to_string(root.join(file)).expect(file);
        assert!(content.contains(text), "{file}");
    }
}
