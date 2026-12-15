"""Exercise curl | sh with a controlling terminal separate from stdin."""

import errno
import os
import pty
import select
import sys


def check_prompt(installer, code, menu):
    pid, fd = pty.fork()
    if not pid:
        command = 'cat "$1" | sh' if menu else 'cat "$1" | sh -s -- --worker'
        os.environ["TERM"] = "xterm-256color"
        os.execl("/bin/sh", "sh", "-c", command, "sh", installer)

    output = bytearray()
    paste = b"\x1b[200~" + code + b"\x1b[201~"
    edits = b"x\x7f\x1b[D\x1b[3~\x1bOC\x1b[1;5C"
    replies = [(b"Code >", b"bad\r"), (b"Expected 43", edits + paste + b"\r")]
    if menu == b"1":
        replies = []
    if menu:
        replies.insert(0, (b"Quick select", menu))
    try:
        while True:
            if not select.select([fd], [], [], 15)[0]:
                raise TimeoutError("Installer did not finish")
            try:
                chunk = os.read(fd, 4096)
            except OSError as exc:
                if exc.errno == errno.EIO:  # Linux PTY after child exit.
                    break
                raise
            if not chunk:
                break
            output.extend(chunk)
            if replies and replies[0][0] in output:
                os.write(fd, replies.pop(0)[1])
    finally:
        os.close(fd)
        _, status = os.waitpid(pid, 0)
    assert code not in output, "Installer echoed the code"
    assert b"stty:" not in output, "Terminal error during menu redraw"
    assert status == 0 and not replies, output.decode()
    if menu == b"1":
        assert b"50%  Unpacking TUI" in output and b"100%  TUI ready" in output
        assert b"Code >" not in output
        return
    assert b"33%  Unpacking" in output or b"33%  Checking installed" in output
    assert b"50%  Registering" in output and b"100%  Worker service started" in output
    assert b"*" * len(code) in output, "Missing masked input"
    assert b"enrolled " in output


if __name__ == "__main__":
    for choose in (b"1", b"\x1b[B\r", b"2", None):
        check_prompt(sys.argv[1], sys.argv[2].encode(), choose)
