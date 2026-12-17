//! The one place where the host starts child processes.

use std::io;

use tokio::process::{Child, Command};
use tokio::sync::Mutex;

/// Guards no data: it only keeps two starts apart.
static START: Mutex<()> = Mutex::const_new(());

/// Starts `command`; only one process at a time is started in the whole host.
///
/// macOS cannot create a pipe and mark it close-on-exec in one step. A process that starts at
/// the same moment can therefore inherit the pipe on which the standard library waits for the
/// other start, which then blocks until that process exits (issue #125).
///
/// Waiting for another start blocks no thread, and the caller can time it out or cancel it. The
/// start itself blocks its thread, so this needs a runtime with more than one.
///
/// # Errors
/// The error of the operating system if the process cannot be started.
pub async fn spawn(command: &mut Command) -> io::Result<Child> {
    let _guard = START.lock().await;
    #[allow(clippy::disallowed_methods)]
    command.spawn()
}

#[cfg(all(test, unix))]
mod tests {
    use std::time::Duration;

    use super::*;

    // parallel-spawn-hang AC-2: waiting for another start blocks no thread, so a time limit applies
    #[test]
    fn test_waiting_for_a_start_can_time_out() {
        // One thread for everything: a blocking lock would never return here, so the result is
        // awaited from outside.
        let (report, result) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime");
            runtime.block_on(async {
                let other_start = START.lock().await;
                let mut command = Command::new("true");
                let limit = Duration::from_millis(50);
                let waiting = tokio::time::timeout(limit, spawn(&mut command)).await;
                drop(other_start);
                let mut child = spawn(&mut command).await.expect("start");
                let status = child.wait().await.expect("end");
                let _ = report.send((waiting.is_err(), status.success()));
            });
        });
        let result = result.recv_timeout(Duration::from_secs(30));
        assert_eq!(result, Ok((true, true)));
    }
}
