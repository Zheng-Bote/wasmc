//! Reads a limited amount of secret input without leaving copies behind.

use std::io::{self, Read};

use zeroize::Zeroizing;

/// Reads `reader` to its end into a buffer that never grows, so that no reallocation leaves an
/// unwiped copy. Returns `None` if there are more than `max` bytes.
///
/// # Errors
/// Returns the I/O error of `reader`.
pub fn read_bounded(mut reader: impl Read, max: usize) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
    let mut buffer = Zeroizing::new(vec![0u8; max.saturating_add(1)]);
    let mut len = 0;
    while len < buffer.len() {
        match reader.read(&mut buffer[len..]) {
            Ok(0) => break,
            Ok(n) => len += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    if len > max {
        return Ok(None);
    }
    buffer.truncate(len);
    Ok(Some(buffer))
}
