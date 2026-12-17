//! Length-bounded readers for bridged peers and the STDIO transport (requirements §10.3,
//! ADR 0011 decision 4). None of them ever holds more than `max` bytes of one frame.

use tokio::io::{AsyncBufRead, AsyncBufReadExt};

/// Error code of an invocation that failed because a peer frame was too large.
pub const FRAME_TOO_LARGE: &str = "FRAME_TOO_LARGE";

/// Result of [`read_bounded_line`].
#[derive(Debug, PartialEq, Eq)]
pub enum LineRead {
    /// One complete line without its trailing `\n`.
    Line(Vec<u8>),
    /// End of input before any byte of a new line.
    Eof,
    /// The line exceeded `max`; `kept` holds its first `max` bytes.
    TooLong { kept: Vec<u8> },
}

/// What [`read_bounded_line`] does with the rest of an oversized line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overflow {
    /// Return at once and leave the rest unread (the caller closes the stream).
    Stop,
    /// Consume the rest up to and including the next `\n` (or EOF) without storing it.
    DiscardRest,
}

/// Reads one `\n`-terminated line of at most `max` bytes. The `\n`, and a `\r` right before
/// it, are not counted and not returned.
///
/// A final line without `\n` before EOF is returned as a line.
///
/// # Errors
/// I/O errors of the underlying reader.
pub async fn read_bounded_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    max: usize,
    overflow: Overflow,
) -> std::io::Result<LineRead> {
    // One extra byte of room for a `\r` that may turn out to precede the `\n`.
    let room_with_cr = max.saturating_add(1);
    let mut line = Vec::new();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(if line.is_empty() {
                LineRead::Eof
            } else if line.len() > max {
                line.truncate(max);
                LineRead::TooLong { kept: line }
            } else {
                LineRead::Line(line)
            });
        }
        let newline = available.iter().position(|b| *b == b'\n');
        let take = newline.unwrap_or(available.len());
        if line.len() + take > room_with_cr {
            let room = room_with_cr - line.len();
            line.extend_from_slice(&available[..room]);
            reader.consume(room);
            line.truncate(max);
            if overflow == Overflow::DiscardRest {
                discard_line(reader).await?;
            }
            return Ok(LineRead::TooLong { kept: line });
        }
        line.extend_from_slice(&available[..take]);
        match newline {
            Some(_) => {
                reader.consume(take + 1);
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                if line.len() > max {
                    line.truncate(max);
                    return Ok(LineRead::TooLong { kept: line });
                }
                return Ok(LineRead::Line(line));
            }
            None => reader.consume(take),
        }
    }
}

async fn discard_line<R: AsyncBufRead + Unpin>(reader: &mut R) -> std::io::Result<()> {
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(());
        }
        if let Some(pos) = available.iter().position(|b| *b == b'\n') {
            reader.consume(pos + 1);
            return Ok(());
        }
        let len = available.len();
        reader.consume(len);
    }
}

/// Error of [`read_bounded_body`].
#[derive(Debug, PartialEq, Eq)]
pub enum BodyError {
    /// The body (or its announced `Content-Length`) exceeded `max` bytes.
    TooLarge { max: usize },
    /// The body could not be read.
    Read(String),
}

/// Reads an HTTP response body of at most `max` bytes, chunk by chunk.
///
/// # Errors
/// [`BodyError::TooLarge`] as soon as `Content-Length` or the running total exceeds `max`;
/// [`BodyError::Read`] on transport errors.
pub async fn read_bounded_body(resp: reqwest::Response, max: usize) -> Result<Vec<u8>, BodyError> {
    read_bounded_body_until(resp, max, |_| false).await
}

/// Like [`read_bounded_body`], but ends as soon as `is_done` returns `true` for a chunk.
///
/// # Errors
/// As [`read_bounded_body`].
pub(crate) async fn read_bounded_body_until(
    mut resp: reqwest::Response,
    max: usize,
    mut is_done: impl FnMut(&[u8]) -> bool,
) -> Result<Vec<u8>, BodyError> {
    if resp
        .content_length()
        .is_some_and(|len| usize::try_from(len).map_or(true, |len| len > max))
    {
        return Err(BodyError::TooLarge { max });
    }
    let mut body = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| BodyError::Read(e.to_string()))?
    {
        if body.len() + chunk.len() > max {
            return Err(BodyError::TooLarge { max });
        }
        body.extend_from_slice(&chunk);
        if is_done(&chunk) {
            break;
        }
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn read_all(input: &[u8], max: usize, overflow: Overflow) -> Vec<LineRead> {
        let mut reader = tokio::io::BufReader::with_capacity(4, input);
        let mut out = Vec::new();
        loop {
            let Ok(next) = read_bounded_line(&mut reader, max, overflow).await else {
                break;
            };
            let eof = next == LineRead::Eof;
            out.push(next);
            if eof {
                break;
            }
        }
        out
    }

    #[tokio::test]
    async fn lines_within_the_limit_are_returned_whole() {
        let got = read_all(b"abc\nde\nfinal", 5, Overflow::Stop).await;
        assert_eq!(
            got,
            vec![
                LineRead::Line(b"abc".to_vec()),
                LineRead::Line(b"de".to_vec()),
                LineRead::Line(b"final".to_vec()),
                LineRead::Eof,
            ]
        );
    }

    #[tokio::test]
    async fn discard_rest_skips_to_the_next_line() {
        let got = read_all(b"abcdefghij\nok\n", 4, Overflow::DiscardRest).await;
        assert_eq!(
            got,
            vec![
                LineRead::TooLong {
                    kept: b"abcd".to_vec()
                },
                LineRead::Line(b"ok".to_vec()),
                LineRead::Eof,
            ]
        );
    }

    #[tokio::test]
    async fn exact_limit_and_crlf_lines_fit() {
        let got = read_all(b"abcd\nwxyz\r\nlast", 4, Overflow::Stop).await;
        assert_eq!(
            got,
            vec![
                LineRead::Line(b"abcd".to_vec()),
                LineRead::Line(b"wxyz".to_vec()),
                LineRead::Line(b"last".to_vec()),
                LineRead::Eof,
            ]
        );
    }

    #[tokio::test]
    async fn one_byte_over_the_limit_is_too_long() {
        let got = read_all(b"abcde\nok\n", 4, Overflow::DiscardRest).await;
        assert_eq!(
            got,
            vec![
                LineRead::TooLong {
                    kept: b"abcd".to_vec()
                },
                LineRead::Line(b"ok".to_vec()),
                LineRead::Eof,
            ]
        );
        let at_eof = read_all(b"abcde", 4, Overflow::DiscardRest).await;
        assert_eq!(
            at_eof,
            vec![
                LineRead::TooLong {
                    kept: b"abcd".to_vec()
                },
                LineRead::Eof,
            ]
        );
    }

    #[tokio::test]
    async fn oversized_final_line_without_newline_is_discarded() {
        let got = read_all(b"abcdefghij", 4, Overflow::DiscardRest).await;
        assert_eq!(
            got,
            vec![
                LineRead::TooLong {
                    kept: b"abcd".to_vec()
                },
                LineRead::Eof,
            ]
        );
    }

    #[tokio::test]
    async fn stop_leaves_the_rest_unread() {
        let mut reader = tokio::io::BufReader::with_capacity(4, &b"abcdefgh\nok\n"[..]);
        let first = read_bounded_line(&mut reader, 3, Overflow::Stop).await;
        assert!(matches!(first, Ok(LineRead::TooLong { ref kept }) if kept == b"abc"));
        let next = read_bounded_line(&mut reader, 100, Overflow::Stop).await;
        // Up to one byte past `max` is read, in case it is the `\r` of a `\r\n`.
        assert!(matches!(next, Ok(LineRead::Line(ref l)) if l == b"efgh"));
    }
}
