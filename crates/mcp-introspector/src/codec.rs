//! Recovering newline-delimited JSON-RPC decoder shared by the client and server stdio
//! streams.
//!
//! Each side adds only its own policy on top: the server admits requests through a
//! concurrency gate, the client ends the stream when a dropped line leaves one of its
//! requests without an answer.

use rmcp::service::{RxJsonRpcMessage, ServiceRole};
use rmcp::transport::async_rw::{JsonRpcMessageCodec, JsonRpcMessageCodecError};
use serde::Deserialize;
use serde::de::IgnoredAny;
use tokio_util::bytes::BytesMut;
use tokio_util::codec::Decoder;

/// Outcome of decoding one line through [`RecoveringCodec`].
///
/// Every variant keeps the stream going. `Message` is boxed because `RxJsonRpcMessage` is
/// far larger than the others, and `Malformed` carries the codec error itself rather than a
/// rendered `String` so that logging it stays lazy.
///
/// # Examples
///
/// ```
/// use mcp_execution_introspector::{DecodedFrame, RecoveringCodec};
/// use rmcp::RoleClient;
/// use tokio_util::bytes::BytesMut;
/// use tokio_util::codec::Decoder;
///
/// let mut codec = RecoveringCodec::<RoleClient>::new(1024);
/// let mut buffer = BytesMut::from("not json\n");
/// let frame = codec.decode(&mut buffer).unwrap();
/// assert!(matches!(frame, Some(DecodedFrame::Malformed { .. })));
/// ```
#[derive(Debug)]
pub enum DecodedFrame<R: ServiceRole> {
    /// A parsed message.
    Message(Box<RxJsonRpcMessage<R>>),
    /// A line that was dropped because it is oversized or does not parse.
    Malformed {
        /// Why the line was dropped.
        error: JsonRpcMessageCodecError,
        /// The line has the shape of a response, so its request will never be answered.
        /// Only reported by a codec built with
        /// [`inspecting_replies`](RecoveringCodec::inspecting_replies).
        lost_reply: bool,
    },
    /// Input consumed without producing a message: a blank line, a line the inner codec
    /// ignores for compatibility, or a chunk of an oversized line being discarded.
    Skipped,
}

/// The fields that tell a JSON-RPC response apart from any other line.
///
/// Ignored values are skipped without recursion, so a response nested too deeply to be
/// decoded is still recognised.
#[derive(Deserialize)]
struct ReplyShape {
    jsonrpc: String,
    id: Option<serde_json::Value>,
    method: Option<IgnoredAny>,
    result: Option<IgnoredAny>,
    error: Option<IgnoredAny>,
}

fn looks_like_reply(line: &[u8]) -> bool {
    serde_json::from_slice::<ReplyShape>(line).is_ok_and(|shape| {
        shape.jsonrpc == "2.0"
            && shape.id.is_some_and(|id| id.is_number() || id.is_string())
            && shape.method.is_none()
            && (shape.result.is_some() || shape.error.is_some())
    })
}

/// Wraps [`JsonRpcMessageCodec`] so a recoverable per-line outcome is folded into an `Ok`
/// item instead of an `Err` or a premature `Ok(None)` (issues #225, #273).
///
/// `tokio_util`'s `FramedImpl` stops decoding the bytes it already holds after either: on the
/// poll following a `Decoder::decode` `Err`, and on every `Ok(None)` — including the one the
/// inner codec returns after consuming a non-standard notification. A message buffered right
/// behind such a line would then wait for another read, forever if the peer is waiting on us.
///
/// `MaxLineLengthExceeded`, `Serde` and any future variant mean "one bad line" and become
/// [`DecodedFrame::Malformed`]. `Io` means the reader itself is broken and stays an `Err`, or
/// a closed descriptor would spin the task. An `Ok(None)` that shrank the buffer becomes
/// [`DecodedFrame::Skipped`]; one that did not is the ordinary "need more bytes". The inner
/// codec is reused across calls because its skip state for an oversized line lives inside it.
///
/// The shrink check is an inference about `JsonRpcMessageCodec`, not a documented contract:
/// it holds because the codec advances the buffer past every line it consumes. Re-check it on
/// each `rmcp` upgrade.
///
/// A blank line is not valid JSON, so it is recognised by peeking before the inner codec runs
/// and reported as `Skipped`, not logged (issues #275, #284).
///
/// # Examples
///
/// ```
/// use mcp_execution_introspector::{DecodedFrame, RecoveringCodec};
/// use rmcp::RoleClient;
/// use tokio_util::bytes::BytesMut;
/// use tokio_util::codec::Decoder;
///
/// let mut codec = RecoveringCodec::<RoleClient>::new(1024);
/// let mut buffer = BytesMut::from("\n");
/// assert!(matches!(codec.decode(&mut buffer).unwrap(), Some(DecodedFrame::Skipped)));
/// ```
#[derive(Debug)]
pub struct RecoveringCodec<R: ServiceRole> {
    inner: JsonRpcMessageCodec<RxJsonRpcMessage<R>>,
    /// Leading bytes already known to hold no newline, so a long line built up over many
    /// small reads is scanned once.
    scan_from: usize,
    /// Set after `MaxLineLengthExceeded` until the next message or parse error: the front of
    /// the buffer may still be the tail of that line, so it must not be peeked.
    assume_mid_discard: bool,
    inspect_replies: bool,
}

impl<R: ServiceRole> RecoveringCodec<R> {
    /// Creates a decoder that drops lines longer than `max_length` bytes.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_introspector::RecoveringCodec;
    /// use rmcp::RoleServer;
    ///
    /// let _codec = RecoveringCodec::<RoleServer>::new(4 * 1024 * 1024);
    /// ```
    #[must_use]
    pub fn new(max_length: usize) -> Self {
        Self {
            inner: JsonRpcMessageCodec::new_with_max_length(max_length),
            scan_from: 0,
            assume_mid_discard: false,
            inspect_replies: false,
        }
    }

    /// Makes [`DecodedFrame::Malformed`] report whether the dropped line was a response.
    ///
    /// Costs a second, shallow parse of every line, so only a caller that waits on replies
    /// should ask for it.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_introspector::{DecodedFrame, RecoveringCodec};
    /// use rmcp::RoleClient;
    /// use tokio_util::bytes::BytesMut;
    /// use tokio_util::codec::Decoder;
    ///
    /// let mut codec = RecoveringCodec::<RoleClient>::new(1024).inspecting_replies();
    /// // A response nested past the parser's recursion limit.
    /// let result = format!("{}{}", "[".repeat(200), "]".repeat(200));
    /// let line = format!("{{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{result}}}\n");
    /// let mut buffer = BytesMut::from(line.as_str());
    /// let frame = codec.decode(&mut buffer).unwrap();
    /// assert!(matches!(
    ///     frame,
    ///     Some(DecodedFrame::Malformed { lost_reply: true, .. })
    /// ));
    /// ```
    #[must_use]
    pub const fn inspecting_replies(mut self) -> Self {
        self.inspect_replies = true;
        self
    }

    /// Returns the length of the next line once its newline is buffered within reach.
    ///
    /// Never mutates `buf`: all consumption stays inside the inner codec, whose own scan
    /// state would otherwise disagree with the buffer.
    fn peek_line(scan_from: &mut usize, max_length: usize, buf: &BytesMut) -> Option<usize> {
        let bound = max_length.saturating_add(1).min(buf.len());
        if *scan_from >= bound {
            return None;
        }
        if let Some(offset) = buf[*scan_from..bound]
            .iter()
            .position(|&byte| byte == b'\n')
        {
            Some(*scan_from + offset)
        } else {
            *scan_from = bound;
            None
        }
    }

    fn drive(
        &mut self,
        buf: &mut BytesMut,
        decode_step: impl FnOnce(
            &mut JsonRpcMessageCodec<RxJsonRpcMessage<R>>,
            &mut BytesMut,
        )
            -> Result<Option<RxJsonRpcMessage<R>>, JsonRpcMessageCodecError>,
    ) -> std::io::Result<Option<DecodedFrame<R>>> {
        let line = if self.assume_mid_discard {
            None
        } else {
            Self::peek_line(&mut self.scan_from, self.inner.max_length(), buf)
                .map(|end| &buf[..end])
        };
        let is_blank = line.is_some_and(|line| line.iter().all(u8::is_ascii_whitespace));
        let is_reply = self.inspect_replies && line.is_some_and(looks_like_reply);

        let len_before = buf.len();
        let result = decode_step(&mut self.inner, buf);
        let consumed = buf.len() < len_before;
        if consumed {
            self.scan_from = 0;
        }
        match result {
            Ok(Some(message)) => {
                self.assume_mid_discard = false;
                Ok(Some(DecodedFrame::Message(Box::new(message))))
            }
            Ok(None) => Ok(consumed.then_some(DecodedFrame::Skipped)),
            Err(JsonRpcMessageCodecError::Io(error)) => Err(error),
            Err(error @ JsonRpcMessageCodecError::Serde(_)) => {
                self.assume_mid_discard = false;
                Ok(Some(if is_blank {
                    DecodedFrame::Skipped
                } else {
                    DecodedFrame::Malformed {
                        error,
                        lost_reply: is_reply,
                    }
                }))
            }
            Err(error) => {
                if matches!(error, JsonRpcMessageCodecError::MaxLineLengthExceeded) {
                    self.assume_mid_discard = true;
                }
                Ok(Some(DecodedFrame::Malformed {
                    error,
                    lost_reply: false,
                }))
            }
        }
    }
}

impl<R: ServiceRole> Decoder for RecoveringCodec<R> {
    type Item = DecodedFrame<R>;
    type Error = std::io::Error;

    fn decode(&mut self, buf: &mut BytesMut) -> std::io::Result<Option<Self::Item>> {
        self.drive(buf, JsonRpcMessageCodec::decode)
    }

    fn decode_eof(&mut self, buf: &mut BytesMut) -> std::io::Result<Option<Self::Item>> {
        self.drive(buf, JsonRpcMessageCodec::decode_eof)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::RoleClient;
    use std::assert_matches;

    const TEST_MAX: usize = 64;

    fn codec() -> RecoveringCodec<RoleClient> {
        RecoveringCodec::new(TEST_MAX)
    }

    fn peek(scan_from: &mut usize, buf: &BytesMut) -> Option<usize> {
        RecoveringCodec::<RoleClient>::peek_line(scan_from, TEST_MAX, buf)
    }

    #[test]
    fn peek_line_leaves_buf_and_cursor_untouched_when_a_line_is_found() {
        let buf = BytesMut::from(&b"{not valid json\nnext"[..]);
        let mut scan_from = 0;

        assert_eq!(peek(&mut scan_from, &buf), Some(15));
        assert_eq!(&buf[..], b"{not valid json\nnext");
        assert_eq!(scan_from, 0);
    }

    #[test]
    fn peek_line_advances_the_cursor_without_a_complete_line() {
        let buf = BytesMut::from(&b"   "[..]);
        let mut scan_from = 0;

        assert_eq!(peek(&mut scan_from, &buf), None);
        assert_eq!(scan_from, buf.len());
    }

    #[test]
    fn peek_line_resumes_from_the_cursor_instead_of_rescanning() {
        // A cursor past a newline is impossible in real use, which is what makes this
        // discriminating: a scan restarting at 0 would report that newline.
        let buf = BytesMut::from(&b"\n    "[..]);
        let mut scan_from = 1;

        assert_eq!(peek(&mut scan_from, &buf), None);
        assert_eq!(scan_from, buf.len());
    }

    #[test]
    fn a_step_that_consumed_without_an_item_is_reported_as_skipped() {
        let mut buf = BytesMut::from(&b"stand-in bytes"[..]);

        let frame = codec().drive(&mut buf, |_, buf| {
            buf.clear();
            Ok(None)
        });

        assert_matches!(frame, Ok(Some(DecodedFrame::Skipped)));
    }

    #[test]
    fn a_step_without_progress_asks_for_more_data() {
        let mut buf = BytesMut::from(&b"an incomplete line"[..]);

        let frame = codec().drive(&mut buf, |_, _| Ok(None));

        assert_matches!(frame, Ok(None));
    }

    #[test]
    fn only_response_shaped_lines_look_like_replies() {
        let deep = format!("{}1{}", "[".repeat(500), "]".repeat(500));
        let nested = format!(r#"{{"jsonrpc":"2.0","id":1,"result":{deep}}}"#);
        assert!(looks_like_reply(nested.as_bytes()));
        assert!(looks_like_reply(
            br#"{"jsonrpc":"2.0","id":"a","error":{"code":1}}"#
        ));

        for line in [
            &br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#[..],
            br#"{"jsonrpc":"2.0","method":"notifications/progress","params":{}}"#,
            br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32700}}"#,
            br#"{"level":"info","id":7,"result":"ok"}"#,
            br#"{"jsonrpc":"2.0","id":7}"#,
            b"Listening on stdio",
        ] {
            assert!(!looks_like_reply(line), "{}", String::from_utf8_lossy(line));
        }
    }
}
