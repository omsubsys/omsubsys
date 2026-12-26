"""Run a command at a terminal of its own, for scripts/test-try-blood.

    test-at-terminal.py TRANSCRIPT WAIT ANSWER [WAIT ANSWER...] -- COMMAND...

For each pair: wait until the output shows WAIT ("sleep:N" waits N seconds),
then type ANSWER (backslash escapes; \\x03 is Ctrl-C). Exits as COMMAND does
and writes what it printed to TRANSCRIPT.
"""
import os
import pty
import select
import sys
import time

split = sys.argv.index("--")
transcript, steps, command = sys.argv[1], sys.argv[2:split], sys.argv[split + 1:]
pid, terminal = pty.fork()
if pid == 0:
    os.execvp(command[0], command)
seen, searched, deadline = b"", 0, time.monotonic() + 600


def read(seconds):
    """False once the command's side of the terminal is closed."""
    global seen
    if select.select([terminal], [], [], seconds)[0]:
        try:
            data = os.read(terminal, 4096)
        except OSError:
            return False
        seen += data
        return bool(data)
    return True


alive = True
for wait, answer in zip(steps[::2], steps[1::2]):
    if wait.startswith("sleep:"):
        until = time.monotonic() + float(wait[6:])
        while alive and time.monotonic() < until:
            alive = read(0.2)
    else:
        while alive and wait.encode() not in seen[searched:] and time.monotonic() < deadline:
            alive = read(0.2)
        searched = len(seen)
    if alive and answer:
        os.write(terminal, answer.encode().decode("unicode_escape").encode())
while alive and time.monotonic() < deadline:
    alive = read(0.2)
with open(transcript, "wb") as out:
    out.write(seen)
done, status = os.waitpid(pid, os.WNOHANG)
if not done:
    time.sleep(1)
    done, status = os.waitpid(pid, os.WNOHANG)
if not done:
    os.kill(pid, 9)
    status = os.waitpid(pid, 0)[1]
sys.exit(os.waitstatus_to_exitcode(status) & 255)
