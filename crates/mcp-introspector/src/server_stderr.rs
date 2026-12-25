//! What the standard error of a stdio server is connected to on Unix.
//!
//! A server leads a process group of its own ([`crate::ProcessTree`]), which is not the
//! terminal's foreground group. On a terminal with `stty tostop` its first write to an inherited
//! standard error would stop it with `SIGTTOU`, so there it gets a pipe instead, and a thread of
//! this process writes what comes out of it to the terminal. Everywhere else it inherits standard
//! error.

use std::fs::File;
use std::io::{ErrorKind, PipeReader, PipeWriter, Read as _, Write as _};
use std::os::fd::AsFd as _;

use nix::sys::signal::{SigSet, SigmaskHow, Signal, pthread_sigmask};
use rustix::termios::{LocalModes, tcgetattr};
use tokio::process::Command;

/// Gives `command` a forwarded pipe as standard error if the inherited one would stop it.
///
/// The terminal is looked at once, here. If forwarding cannot be set up the command is left as it
/// is.
pub fn forward_on_tostop_terminal(command: &mut Command) {
    let stderr = std::io::stderr();
    let tostop =
        tcgetattr(&stderr).is_ok_and(|modes| modes.local_modes.contains(LocalModes::TOSTOP));
    if !tostop {
        return;
    }
    match forwarding_pipe() {
        Ok(writer) => {
            command.stderr(writer);
        }
        Err(error) => tracing::debug!("cannot forward the server's standard error: {error}"),
    }
}

/// Starts the forwarding thread and returns the end of its pipe that the server writes to.
///
/// The thread is never joined, so a terminal that takes no output cannot hold up the exit. It
/// ends when every process holding the pipe has closed it.
fn forwarding_pipe() -> std::io::Result<PipeWriter> {
    // A descriptor of its own: a blocked write must not hold the lock of `std::io::stderr`.
    let terminal = File::from(std::io::stderr().as_fd().try_clone_to_owned()?);
    let (server, writer) = std::io::pipe()?;
    // This process may be in the background itself: `run` hands the terminal to the script. A
    // thread that blocks SIGTTOU writes all the same, and a new thread takes the mask of the one
    // that starts it.
    let mut ttou = SigSet::empty();
    ttou.add(Signal::SIGTTOU);
    let mut previous = SigSet::empty();
    pthread_sigmask(SigmaskHow::SIG_BLOCK, Some(&ttou), Some(&mut previous))?;
    let started = std::thread::Builder::new()
        .name("server-stderr".to_string())
        .spawn(move || forward(server, terminal));
    if let Err(error) = pthread_sigmask(SigmaskHow::SIG_SETMASK, Some(&previous), None) {
        tracing::debug!("could not restore the signal mask: {error}");
    }
    started?;
    Ok(writer)
}

/// Copies what the server writes, unchanged, until the pipe closes.
fn forward(mut server: PipeReader, mut terminal: File) {
    let mut buffer = [0; 4096];
    loop {
        match server.read(&mut buffer) {
            Ok(0) => break,
            // A failed write must not end the reading: the server would block or get `EPIPE`.
            Ok(read) => {
                let _lost = terminal.write_all(&buffer[..read]);
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
}
