//! LSP `Content-Length` framing: encoding and incremental parsing of JSON-RPC frames.
//!
//! The LSP base protocol frames each JSON-RPC message with an ASCII header block terminated
//! by an empty line (`\r\n\r\n`), where `Content-Length` names the body byte length. This
//! module is deliberately synchronous and allocation-light, parsing as many coalesced frames
//! as are complete and returning [`Ok(None)`](parse_next_frame) for a split frame awaiting more
//! bytes.

use std::fmt;

/// Maximum accepted frame body size (64 MiB). A larger `Content-Length` is rejected before
/// buffering the body so a hostile peer cannot drive unbounded memory growth.
pub const MAX_FRAME_SIZE: usize = 64 * 1024 * 1024;

/// Why a frame could not be parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameError {
    /// A header line was not `Name: value` form.
    MalformedHeader,
    /// The header block had no `Content-Length` header.
    MissingContentLength,
    /// The `Content-Length` value was empty, non-numeric, or overflowed.
    InvalidContentLength,
    /// The announced body length exceeds [`MAX_FRAME_SIZE`].
    TooLarge {
        /// The length advertised by the peer.
        length: u64,
        /// The maximum accepted length.
        max: usize,
    },
    /// The frame body was not valid UTF-8.
    InvalidUtf8,
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FrameError::MalformedHeader => f.write_str("malformed LSP header line"),
            FrameError::MissingContentLength => f.write_str("missing Content-Length header"),
            FrameError::InvalidContentLength => f.write_str("invalid Content-Length header"),
            FrameError::TooLarge { length, max } => {
                write!(f, "frame length {length} exceeds maximum {max}")
            }
            FrameError::InvalidUtf8 => f.write_str("frame body is not valid UTF-8"),
        }
    }
}

impl std::error::Error for FrameError {}

/// Encode the JSON body as a framed LSP message.
#[must_use]
pub fn encode_frame(json_body: &str) -> Vec<u8> {
    let header = format!("Content-Length: {}\r\n\r\n", json_body.len());
    let mut out = Vec::with_capacity(header.len() + json_body.len());
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(json_body.as_bytes());
    out
}

/// Find the byte offset of the `\r\n\r\n` header terminator at or after `from`.
fn find_header_end(buf: &[u8], from: usize) -> Option<usize> {
    let tail = buf.get(from..)?;
    if tail.len() < 4 {
        return None;
    }
    tail.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|relative| from + relative)
}

/// Trim ASCII whitespace (space and tab) from both ends of a header value.
fn trim_ascii_ws(mut bytes: &[u8]) -> &[u8] {
    while let Some((&first, rest)) = bytes.split_first() {
        if first == b' ' || first == b'\t' {
            bytes = rest;
        } else {
            break;
        }
    }
    while let Some((&last, rest)) = bytes.split_last() {
        if last == b' ' || last == b'\t' {
            bytes = rest;
        } else {
            break;
        }
    }
    bytes
}

/// Parse one header line; update `content_length` when it is the `Content-Length` header.
fn parse_header_line(line: &[u8], content_length: &mut Option<u64>) -> Result<(), FrameError> {
    let Some(colon) = line.iter().position(|&b| b == b':') else {
        return Err(FrameError::MalformedHeader);
    };
    let (Some(raw_name), Some(raw_value)) = (line.get(..colon), line.get(colon + 1..)) else {
        return Err(FrameError::MalformedHeader);
    };
    let name = trim_ascii_ws(raw_name);
    let value = trim_ascii_ws(raw_value);
    if !name.eq_ignore_ascii_case(b"content-length") {
        // Extra headers such as `Content-Type` are tolerated and ignored.
        return Ok(());
    }
    if value.is_empty() {
        return Err(FrameError::InvalidContentLength);
    }
    let mut len: u64 = 0;
    for &byte in value {
        if !byte.is_ascii_digit() {
            return Err(FrameError::InvalidContentLength);
        }
        len = len
            .checked_mul(10)
            .and_then(|v| v.checked_add(u64::from(byte - b'0')))
            .ok_or(FrameError::InvalidContentLength)?;
    }
    if len > MAX_FRAME_SIZE as u64 {
        return Err(FrameError::TooLarge {
            length: len,
            max: MAX_FRAME_SIZE,
        });
    }
    *content_length = Some(len);
    Ok(())
}

/// Parse the next complete frame starting at `pos` in `buf`.
///
/// Returns:
/// - `Ok(Some((body, next_pos)))` when a full valid frame was parsed;
/// - `Ok(None)` when more bytes are needed (incomplete header or body);
/// - `Err(FrameError)` for a malformed header, bad/oversized `Content-Length`, or non-UTF-8 body.
///
/// A declared frame larger than [`MAX_FRAME_SIZE`] is rejected as soon as the header is parsed,
/// without waiting for the body bytes.
pub fn parse_next_frame(buf: &[u8], pos: usize) -> Result<Option<(String, usize)>, FrameError> {
    if pos >= buf.len() {
        return Ok(None);
    }
    let Some(header_end) = find_header_end(buf, pos) else {
        let pending = buf.len() - pos;
        if pending > MAX_FRAME_SIZE {
            return Err(FrameError::TooLarge {
                length: pending as u64,
                max: MAX_FRAME_SIZE,
            });
        }
        return Ok(None);
    };
    let mut content_length: Option<u64> = None;
    if header_end > pos {
        let mut line_start = pos;
        loop {
            let Some(header_slice) = buf.get(line_start..header_end) else {
                return Err(FrameError::MalformedHeader);
            };
            let rel_end = header_slice.windows(2).position(|w| w == b"\r\n");
            let line_end = rel_end.map_or(header_end, |relative| line_start + relative);
            let Some(line) = buf.get(line_start..line_end) else {
                return Err(FrameError::MalformedHeader);
            };
            parse_header_line(line, &mut content_length)?;
            if line_end >= header_end {
                break;
            }
            line_start = line_end + 2;
        }
    }
    let Some(length) = content_length else {
        return Err(FrameError::MissingContentLength);
    };
    let body_start = header_end + 4;
    let length = usize::try_from(length).map_err(|_| FrameError::TooLarge {
        length,
        max: MAX_FRAME_SIZE,
    })?;
    let Some(body_end) = body_start.checked_add(length) else {
        return Err(FrameError::TooLarge {
            length: length as u64,
            max: MAX_FRAME_SIZE,
        });
    };
    let Some(body_bytes) = buf.get(body_start..body_end) else {
        return Ok(None);
    };
    let body = std::str::from_utf8(body_bytes)
        .map_err(|_| FrameError::InvalidUtf8)?
        .to_string();
    Ok(Some((body, body_end)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_a_frame() {
        let body = r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#;
        let framed = encode_frame(body);
        assert!(framed.starts_with(b"Content-Length: "));
        let parsed = parse_next_frame(&framed, 0).unwrap().unwrap();
        assert_eq!(parsed.0, body);
        assert_eq!(parsed.1, framed.len());
    }

    #[test]
    fn split_frame_returns_none_until_complete() {
        let body = r#"{"jsonrpc":"2.0","id":1}"#;
        let framed = encode_frame(body);
        // Partial header.
        assert_eq!(parse_next_frame(&framed[..10], 0).unwrap(), None);
        // Header complete, body partial.
        let header_len = framed.len() - body.len();
        assert_eq!(
            parse_next_frame(&framed[..header_len + 5], 0).unwrap(),
            None
        );
        // Complete.
        let (parsed, next) = parse_next_frame(&framed, 0).unwrap().unwrap();
        assert_eq!(parsed, body);
        assert_eq!(next, framed.len());
    }

    #[test]
    fn parses_coalesced_frames() {
        let a = r#"{"id":1}"#;
        let b = r#"{"id":2}"#;
        let mut buf = encode_frame(a);
        buf.extend_from_slice(&encode_frame(b));
        let (first, next) = parse_next_frame(&buf, 0).unwrap().unwrap();
        assert_eq!(first, a);
        let (second, end) = parse_next_frame(&buf, next).unwrap().unwrap();
        assert_eq!(second, b);
        assert_eq!(end, buf.len());
        assert_eq!(parse_next_frame(&buf, end).unwrap(), None);
    }

    #[test]
    fn header_name_is_case_insensitive_and_extra_headers_are_tolerated() {
        let body = "{}";
        let raw = format!(
            "content-length: {}\r\nContent-Type: application/vscode-jsonrpc; charset=utf-8\r\n\r\n{}",
            body.len(),
            body
        );
        let (parsed, next) = parse_next_frame(raw.as_bytes(), 0).unwrap().unwrap();
        assert_eq!(parsed, body);
        assert_eq!(next, raw.len());
    }

    #[test]
    fn tolerates_whitespace_around_content_length_value() {
        let raw = b"Content-Length:\t 2 \r\n\r\n{}";
        let (parsed, _) = parse_next_frame(raw, 0).unwrap().unwrap();
        assert_eq!(parsed, "{}");
    }

    #[test]
    fn rejects_malformed_header_line() {
        let raw = b"not-a-header\r\n\r\n{}";
        assert_eq!(parse_next_frame(raw, 0), Err(FrameError::MalformedHeader));
    }

    #[test]
    fn rejects_missing_content_length() {
        let raw = b"Content-Type: application/json\r\n\r\n{}";
        assert_eq!(
            parse_next_frame(raw, 0),
            Err(FrameError::MissingContentLength)
        );
    }

    #[test]
    fn rejects_invalid_content_length_values() {
        for raw in [
            b"Content-Length:\r\n\r\n".as_slice(),
            b"Content-Length: abc\r\n\r\n".as_slice(),
            b"Content-Length: -1\r\n\r\n".as_slice(),
            b"Content-Length: 99999999999999999999999999999999\r\n\r\n".as_slice(),
        ] {
            assert_eq!(
                parse_next_frame(raw, 0),
                Err(FrameError::InvalidContentLength),
                "raw={raw:?}"
            );
        }
    }

    #[test]
    fn rejects_oversized_frame_without_waiting_for_body() {
        let raw = format!("Content-Length: {}\r\n\r\n", MAX_FRAME_SIZE + 1);
        assert_eq!(
            parse_next_frame(raw.as_bytes(), 0),
            Err(FrameError::TooLarge {
                length: (MAX_FRAME_SIZE + 1) as u64,
                max: MAX_FRAME_SIZE,
            })
        );
    }

    #[test]
    fn rejects_invalid_utf8_body() {
        let mut raw = b"Content-Length: 2\r\n\r\n".to_vec();
        raw.extend_from_slice(&[0xff, 0xfe]);
        assert_eq!(parse_next_frame(&raw, 0), Err(FrameError::InvalidUtf8));
    }

    #[test]
    fn accepts_zero_length_body() {
        let raw = b"Content-Length: 0\r\n\r\n";
        let (body, next) = parse_next_frame(raw, 0).unwrap().unwrap();
        assert_eq!(body, "");
        assert_eq!(next, raw.len());
    }

    #[test]
    fn rejects_oversized_unterminated_header() {
        let raw = vec![b'X'; MAX_FRAME_SIZE + 1];
        assert_eq!(
            parse_next_frame(&raw, 0),
            Err(FrameError::TooLarge {
                length: (MAX_FRAME_SIZE + 1) as u64,
                max: MAX_FRAME_SIZE,
            })
        );
    }

    #[test]
    fn parse_at_end_or_past_end_is_none() {
        assert_eq!(parse_next_frame(b"", 0).unwrap(), None);
        assert_eq!(parse_next_frame(b"abc", 3).unwrap(), None);
        assert_eq!(parse_next_frame(b"abc", 99).unwrap(), None);
    }
}
