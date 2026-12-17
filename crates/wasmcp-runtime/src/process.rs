//! The one place where the host starts child processes.

use std::io;
use std::sync::{Mutex, PoisonError};

use tokio::process::{Child, Command};

/// Starts `command`; only one process at a time is started in the whole host.
///
/// macOS cannot create a pipe and mark it close-on-exec in one step. A process that starts at
/// the same moment can therefore inherit the pipe on which the standard library waits for the
/// other start, which then blocks until that process exits (issue #125).
///
/// # Errors
/// The error of the operating system if the process cannot be started.
pub fn spawn(command: &mut Command) -> io::Result<Child> {
    // Guards no data: it only keeps two starts apart.
    static START: Mutex<()> = Mutex::new(());
    let _guard = START.lock().unwrap_or_else(PoisonError::into_inner);
    #[allow(clippy::disallowed_methods)]
    command.spawn()
}
