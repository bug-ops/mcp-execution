//! Where log lines go: standard error, written by the logging thread or by a thread of its own.
//!
//! `run` needs the latter. Its task logs and watches the stop signals, so a write to a standard
//! error that nobody reads would swallow them (#863). And while its script holds the terminal the
//! runner is a background process group, which a write to a terminal with `stty tostop` stops
//! with `SIGTTOU` unless the writing thread blocks that signal (#868).

use std::io::{self, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError};
use std::time::{Duration, Instant};

/// Longest a caller waits for its line to be written before it goes on without it.
const WRITE_WAIT: Duration = Duration::from_millis(200);

/// Lines held for a standard error that takes none; further ones are dropped and counted.
const QUEUE_LINES: usize = 1024;

/// How often [`LogOutput::drain`] looks for room in a full queue.
const DRAIN_RETRY: Duration = Duration::from_millis(5);

/// The destination of log lines.
#[derive(Debug, Clone)]
pub enum LogOutput {
    /// The logging thread writes to standard error itself.
    Stderr,
    /// A thread of its own writes to standard error.
    Background(BackgroundWriter),
}

impl LogOutput {
    /// Starts the writing thread of [`LogOutput::Background`].
    ///
    /// # Errors
    ///
    /// Returns an error when the thread cannot be started.
    pub fn background() -> io::Result<Self> {
        BackgroundWriter::start(io::stderr()).map(Self::Background)
    }

    /// Waits up to `bound` for the lines still queued to be written.
    pub fn drain(&self, bound: Duration) {
        if let Self::Background(writer) = self {
            writer.drain(bound);
        }
    }
}

impl Write for LogOutput {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Stderr => io::stderr().write(buf),
            Self::Background(writer) => {
                writer.line(buf.to_vec());
                Ok(buf.len())
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Stderr => io::stderr().flush(),
            Self::Background(_) => Ok(()),
        }
    }
}

/// What the writing thread is asked to do.
#[derive(Debug)]
enum Request {
    /// Write this log line.
    Line(Vec<u8>),
    /// Write the count of the lines dropped so far; [`LogOutput::drain`] waits for it.
    Mark,
}

/// A queued [`Request`]; `_done` is dropped, which wakes its sender, once it has been served.
#[derive(Debug)]
struct Queued {
    request: Request,
    _done: Sender<()>,
}

/// The sending end of a writing thread.
///
/// While the sink takes output a line is written before the call returns, so it keeps its order
/// with what the caller prints next. Once a line has waited [`WRITE_WAIT`] in vain, nobody waits
/// until the thread has caught up.
#[derive(Debug, Clone)]
pub struct BackgroundWriter {
    lines: SyncSender<Queued>,
    stalled: Arc<AtomicBool>,
    dropped: Arc<AtomicUsize>,
}

impl BackgroundWriter {
    fn start(sink: impl Write + Send + 'static) -> io::Result<Self> {
        let (lines, queued) = mpsc::sync_channel(QUEUE_LINES);
        let writer = Self {
            lines,
            stalled: Arc::default(),
            dropped: Arc::default(),
        };
        let (stalled, dropped) = (Arc::clone(&writer.stalled), Arc::clone(&writer.dropped));
        let start = move || {
            std::thread::Builder::new()
                .name("log".to_string())
                .spawn(move || write_lines(&queued, sink, &stalled, &dropped))
                .map(drop)
        };
        // The new thread takes the mask of the one that starts it.
        #[cfg(unix)]
        crate::runtime::tty::with_sigttou_blocked(start)?;
        #[cfg(not(unix))]
        start()?;
        Ok(writer)
    }

    fn queue(&self, request: Request) -> Result<Receiver<()>, TrySendError<Queued>> {
        let (served, done) = mpsc::channel();
        self.lines.try_send(Queued {
            request,
            _done: served,
        })?;
        Ok(done)
    }

    fn line(&self, bytes: Vec<u8>) {
        let Ok(done) = self.queue(Request::Line(bytes)) else {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        };
        if !self.stalled.load(Ordering::Relaxed)
            && done.recv_timeout(WRITE_WAIT) == Err(RecvTimeoutError::Timeout)
        {
            self.stalled.store(true, Ordering::Relaxed);
        }
    }

    fn drain(&self, bound: Duration) {
        let deadline = Instant::now() + bound;
        let left = || deadline.saturating_duration_since(Instant::now());
        loop {
            match self.queue(Request::Mark) {
                Ok(done) => {
                    let _served_or_overdue = done.recv_timeout(left());
                    return;
                }
                // The channel has no bounded send.
                Err(TrySendError::Full(_)) if !left().is_zero() => {
                    std::thread::sleep(DRAIN_RETRY.min(left()));
                }
                Err(_) => return,
            }
        }
    }
}

fn report_dropped(sink: &mut impl Write, dropped: &AtomicUsize) {
    let lost = dropped.swap(0, Ordering::Relaxed);
    if lost > 0 {
        let _lost = writeln!(sink, "{lost} log lines dropped: standard error was blocked");
    }
}

/// Serves the queued requests until every sender is gone.
fn write_lines(
    queued: &Receiver<Queued>,
    mut sink: impl Write,
    stalled: &AtomicBool,
    dropped: &AtomicUsize,
) {
    // A failed write must not end the thread: later lines may still get through.
    while let Ok(next) = queued.try_recv().or_else(|_| {
        report_dropped(&mut sink, dropped);
        stalled.store(false, Ordering::Relaxed);
        queued.recv()
    }) {
        match next.request {
            Request::Line(bytes) => {
                let _lost = sink.write_all(&bytes).and_then(|()| sink.flush());
            }
            Request::Mark => report_dropped(&mut sink, dropped),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::Instant;

    use super::*;

    /// A sink that takes nothing until `gate` is dropped.
    struct Gated {
        gate: Receiver<()>,
        written: Arc<Mutex<Vec<u8>>>,
    }

    impl Write for Gated {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let _opened = self.gate.recv();
            self.written.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn gated() -> (BackgroundWriter, Sender<()>, Arc<Mutex<Vec<u8>>>) {
        let (open, gate) = mpsc::channel();
        let written = Arc::new(Mutex::new(Vec::new()));
        let sink = Gated {
            gate,
            written: Arc::clone(&written),
        };
        (BackgroundWriter::start(sink).unwrap(), open, written)
    }

    #[test]
    fn a_line_is_written_before_the_call_returns() {
        let (writer, open, written) = gated();
        drop(open);

        writer.line(b"one\n".to_vec());

        assert_eq!(*written.lock().unwrap(), b"one\n");
    }

    #[test]
    fn drain_waits_for_a_full_queue_and_the_count_of_dropped_lines() {
        let (writer, open, written) = gated();
        for _ in 0..QUEUE_LINES + 50 {
            writer.line(b"line\n".to_vec());
        }
        let opener = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(open);
        });

        writer.drain(Duration::from_secs(60));
        let text = String::from_utf8(written.lock().unwrap().clone()).unwrap();
        opener.join().unwrap();

        let kept = text.lines().filter(|line| *line == "line").count();
        assert!(kept >= QUEUE_LINES, "{kept} lines written at return");
        assert!(text.contains("log lines dropped"), "no count at return");
    }

    #[test]
    fn the_count_of_dropped_lines_is_written_before_drain_is_released() {
        let (lines, queued) = mpsc::sync_channel(QUEUE_LINES);
        let writer = BackgroundWriter {
            lines,
            stalled: Arc::default(),
            dropped: Arc::new(AtomicUsize::new(3)),
        };
        let dropped = Arc::clone(&writer.dropped);
        for request in [
            Request::Line(b"before\n".to_vec()),
            Request::Mark,
            Request::Line(b"after\n".to_vec()),
        ] {
            writer.queue(request).unwrap();
        }
        drop(writer);
        let mut written = Vec::new();

        write_lines(&queued, &mut written, &AtomicBool::new(false), &dropped);

        assert_eq!(
            String::from_utf8(written).unwrap(),
            "before\n3 log lines dropped: standard error was blocked\nafter\n"
        );
    }

    #[test]
    fn drain_of_a_blocked_sink_returns_at_its_bound() {
        let (writer, open, _written) = gated();
        for _ in 0..QUEUE_LINES + 50 {
            writer.line(b"line\n".to_vec());
        }
        let started = Instant::now();

        writer.drain(Duration::from_millis(100));

        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_millis(100), "{elapsed:?}");
        assert!(elapsed < Duration::from_secs(30), "{elapsed:?}");
        drop(open);
    }

    #[test]
    fn a_blocked_sink_delays_one_line_and_loses_only_what_the_queue_cannot_hold() {
        let (writer, open, written) = gated();
        let started = Instant::now();

        for _ in 0..QUEUE_LINES + 50 {
            writer.line(b"line\n".to_vec());
        }

        assert!(started.elapsed() < Duration::from_secs(30));
        drop(open);
        let deadline = Instant::now() + Duration::from_secs(30);
        let text = loop {
            let text = String::from_utf8(written.lock().unwrap().clone()).unwrap();
            if text.contains("log lines dropped") {
                break text;
            }
            assert!(Instant::now() < deadline, "no count of dropped lines");
            std::thread::yield_now();
        };
        let kept = text.lines().filter(|line| *line == "line").count();
        assert!((QUEUE_LINES..=QUEUE_LINES + 1).contains(&kept), "{kept}");
        assert!(
            text.ends_with(&format!(
                "{} log lines dropped: standard error was blocked\n",
                QUEUE_LINES + 50 - kept
            )),
            "{text}"
        );
    }
}
