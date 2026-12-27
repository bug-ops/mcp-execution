"""Runs a program on a pseudo-terminal and answers its prompt once the output goes quiet.

Usage: approve_driver.py ANSWER PROGRAM [ARG ...]

ANSWER is typed as a line; the word EOF types Ctrl-D instead. When EDIT_PATH and EDIT_CONTENT are
set, the file is overwritten just before the answer is typed. Waiting for quiet output keeps the
tests independent of the wording of the prompt. A final `DRIVER-EXIT <code>` line carries the exit
code.
"""

import os
import pty
import select
import signal
import sys
import time

DEADLINE_SECONDS = 60
QUIET_SECONDS = 2.0


def main():
    answer = sys.argv[1]
    program = sys.argv[2:]
    edit = (os.environ.pop("EDIT_PATH", None), os.environ.pop("EDIT_CONTENT", None))
    pid, master = pty.fork()
    if pid == 0:
        os.execv(program[0], program)

    start = last = time.time()
    seen = False
    answered = False
    while time.time() - start < DEADLINE_SECONDS:
        ready, _, _ = select.select([master], [], [], 0.1)
        if ready:
            try:
                chunk = os.read(master, 4096)
            except OSError:
                chunk = b""
            if not chunk:
                break
            seen = True
            last = time.time()
            sys.stdout.buffer.write(chunk)
            sys.stdout.buffer.flush()
        elif seen and not answered and time.time() - last >= QUIET_SECONDS:
            if edit[0]:
                with open(edit[0], "w", encoding="utf-8") as file:
                    file.write(edit[1])
            os.write(master, b"\x04" if answer == "EOF" else answer.encode() + b"\n")
            answered = True
    timed_out = time.time() - start >= DEADLINE_SECONDS
    if timed_out:
        os.kill(pid, signal.SIGKILL)
    _, raw = os.waitpid(pid, 0)
    print("\nDRIVER-EXIT %d" % (-9 if timed_out else os.waitstatus_to_exitcode(raw)))


main()
