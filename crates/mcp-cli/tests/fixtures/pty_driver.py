"""Runs a shell command on a pseudo-terminal for the terminal acceptance tests.

Usage: pty_driver.py [--job] SHELL_COMMAND [MARKER=TEXT ...]

The command runs under `sh -c` as the session leader of a new pseudo-terminal, so it has a
controlling terminal. With `--job` the session leader does job control itself instead: the command
runs as the foreground job, in a process group of its own that is not orphaned, and a job that
stops is killed and reported as a `DRIVER-JOB-STOPPED <signal>` line. Whenever MARKER first appears
in the terminal output, TEXT (with Python escapes such as \\n and \\x03) is typed. The terminal
output is copied to stdout, followed by a final `DRIVER-EXIT <code>` line carrying the exit code of
the command.
"""

import codecs
import os
import pty
import select
import signal
import sys
import time

DEADLINE_SECONDS = 90
JOB_STOPPED_EXIT = 125


def run_as_foreground_job(command):
    """Runs `command` as the foreground job of this session leader and exits with its status.

    `sh -c 'set -m; ...'` is not used for this: its job was sometimes stopped before it executed
    the program (#889).
    """
    # Ignored so that this process, in the background once the job holds the terminal, can still
    # write to it on a `tostop` terminal.
    signal.signal(signal.SIGTTOU, signal.SIG_IGN)
    released, release = os.pipe()
    job = os.fork()
    if job == 0:
        os.close(release)
        os.read(released, 1)
        for number in (
            signal.SIGINT,
            signal.SIGQUIT,
            signal.SIGPIPE,
            signal.SIGXFSZ,
            signal.SIGTSTP,
            signal.SIGTTIN,
            signal.SIGTTOU,
        ):
            signal.signal(number, signal.SIG_DFL)
        os.execvp("sh", ["sh", "-c", command])
    os.close(released)
    # Only this side sets the group: when the job did so too, one of the two concurrent calls
    # sometimes failed with EPERM on macOS. The job waits until it is released, so it cannot
    # execute or exit before it has its group and the terminal.
    os.setpgid(job, job)
    os.tcsetpgrp(0, job)
    os.write(release, b"\0")
    os.close(release)

    _, raw = os.waitpid(job, os.WUNTRACED)
    if os.WIFSTOPPED(raw):
        os.killpg(job, signal.SIGKILL)
        os.waitpid(job, 0)
        name = signal.Signals(os.WSTOPSIG(raw)).name
        os.write(1, b"\nDRIVER-JOB-STOPPED %s\n" % name.encode())
        os._exit(JOB_STOPPED_EXIT)
    code = os.waitstatus_to_exitcode(raw)
    os._exit(128 - code if code < 0 else code)


def main():
    job_control = sys.argv[1] == "--job"
    command, *typed = sys.argv[2:] if job_control else sys.argv[1:]
    pending = [
        (marker, codecs.decode(text, "unicode_escape").encode())
        for marker, _, text in (arg.partition("=") for arg in typed)
    ]
    pid, master = pty.fork()
    if pid == 0:
        if job_control:
            run_as_foreground_job(command)
        os.execvp("sh", ["sh", "-c", command])

    seen = b""
    status = None
    start = time.time()
    while time.time() - start < DEADLINE_SECONDS:
        ready, _, _ = select.select([master], [], [], 0.1)
        if ready:
            try:
                chunk = os.read(master, 4096)
            except OSError:
                chunk = b""
            if not chunk:
                break
            seen += chunk
            sys.stdout.buffer.write(chunk)
            sys.stdout.buffer.flush()
            for entry in list(pending):
                if entry[0].encode() in seen:
                    os.write(master, entry[1])
                    pending.remove(entry)
    timed_out = time.time() - start >= DEADLINE_SECONDS
    if timed_out:
        os.kill(pid, signal.SIGKILL)
    try:
        _, raw = os.waitpid(pid, 0)
        status = -9 if timed_out else os.waitstatus_to_exitcode(raw)
    except ChildProcessError:
        status = -1
    print("\nDRIVER-EXIT %d" % status)


main()
