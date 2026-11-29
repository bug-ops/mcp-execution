//! The one bounded read shared by every reader of a size-limited input.
//!
//! Each caller keeps its own rules for opening the input and for what an overflow means; this
//! module only guarantees that at most one byte past the limit is ever read, and that no more
//! than the limit is returned.

use std::io::{self, Read};

/// What [`read_bounded`] found: the whole stream, or only its start.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::{BoundedBytes, read_bounded};
///
/// let outcome = read_bounded(&b"abc"[..], 2).unwrap();
/// assert_eq!(outcome, BoundedBytes::Truncated(b"ab".to_vec()));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub enum BoundedBytes {
    /// The stream held at most the limit; these are all of its bytes.
    Complete(Vec<u8>),
    /// The stream is longer than the limit; these are exactly its first `limit` bytes.
    Truncated(Vec<u8>),
}

/// Reads `reader` up to `limit` bytes and reports whether it held more.
///
/// A size checked before a read can be outdated by the time of the read, so the bound is applied
/// to the bytes actually read. At most `limit + 1` bytes are consumed from `reader`. The call
/// blocks; async callers run it on a blocking task.
///
/// # Errors
///
/// Returns the reader's error; `Interrupted` reads are retried.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::{BoundedBytes, read_bounded};
///
/// let outcome = read_bounded(&b"abc"[..], 3).unwrap();
/// assert_eq!(outcome, BoundedBytes::Complete(b"abc".to_vec()));
/// ```
pub fn read_bounded<R: Read>(reader: R, limit: u64) -> io::Result<BoundedBytes> {
    let mut bytes = Vec::new();
    reader
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)?;
    // A limit that does not fit `usize` cannot be exceeded by a `Vec`.
    Ok(match usize::try_from(limit) {
        Ok(limit) if bytes.len() > limit => {
            bytes.truncate(limit);
            BoundedBytes::Truncated(bytes)
        }
        _ => BoundedBytes::Complete(bytes),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An endless stream of `x` that counts the bytes taken from it.
    struct Counting(u64);

    impl Read for Counting {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            buf.fill(b'x');
            self.0 += buf.len() as u64;
            Ok(buf.len())
        }
    }

    fn read(input: &[u8], limit: u64) -> BoundedBytes {
        read_bounded(input, limit).unwrap()
    }

    #[test]
    fn a_stream_within_the_limit_is_complete() {
        assert_eq!(read(b"", 4), BoundedBytes::Complete(Vec::new()));
        assert_eq!(read(b"abcd", 4), BoundedBytes::Complete(b"abcd".to_vec()));
    }

    #[test]
    fn a_longer_stream_is_cut_to_the_limit() {
        assert_eq!(read(b"abcde", 4), BoundedBytes::Truncated(b"abcd".to_vec()));
        assert_eq!(
            read(&[b'a'; 10_000], 4),
            BoundedBytes::Truncated(b"aaaa".to_vec())
        );
    }

    #[test]
    fn a_zero_limit_holds_nothing() {
        assert_eq!(read(b"", 0), BoundedBytes::Complete(Vec::new()));
        assert_eq!(read(b"a", 0), BoundedBytes::Truncated(Vec::new()));
    }

    #[test]
    fn the_largest_limit_does_not_overflow() {
        assert_eq!(
            read(b"abc", u64::MAX),
            BoundedBytes::Complete(b"abc".to_vec())
        );
    }

    #[test]
    fn no_more_than_one_byte_past_the_limit_is_consumed() {
        let mut reader = Counting(0);

        let outcome = read_bounded(&mut reader, 100).unwrap();

        assert_eq!(outcome, BoundedBytes::Truncated(vec![b'x'; 100]));
        assert_eq!(reader.0, 101);
    }

    #[test]
    fn an_interrupted_read_is_retried_and_other_errors_are_returned() {
        struct Flaky(Vec<io::Result<&'static [u8]>>);

        impl Read for Flaky {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let mut next = self.0.pop().unwrap_or(Ok(b""))?;
                next.read(buf)
            }
        }

        let interrupted = Flaky(vec![Ok(b"a"), Err(io::ErrorKind::Interrupted.into())]);
        assert_eq!(
            read_bounded(interrupted, 4).unwrap(),
            BoundedBytes::Complete(b"a".to_vec())
        );
        let broken = Flaky(vec![Err(io::ErrorKind::PermissionDenied.into())]);
        assert_eq!(
            read_bounded(broken, 4).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
    }
}
