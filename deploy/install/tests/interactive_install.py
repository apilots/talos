"""Exercise curl | sh interactive component selection via a controlling PTY."""

import errno
import os
import pty
import select
import sys


def check_menu(installer, keys, expected_product, locale):
    pid, fd = pty.fork()
    if not pid:
        os.environ.update(TERM="xterm-256color", LANG=locale, LC_ALL=locale)
        os.execl("/bin/sh", "sh", "-c", 'cat "$1" | sh', "sh", installer)

    output = bytearray()
    replies = [(b"Quick select", keys)]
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
    assert b"stty:" not in output, "Terminal error during menu redraw"
    assert status == 0 and not replies, output.decode()
    assert (
        f"50%  Unpacking {expected_product}".encode() in output
        or f"50%  Checking installed {expected_product}".encode() in output
    ), output.decode()
    assert f"100%  {expected_product} ready".encode() in output, output.decode()


if __name__ == "__main__":
    for keys, expected_product, locale in (
        (b"1", "TUI", "C"),
        (b"\x1b[B\r", "Server", "en_US.UTF-8"),
        (b"\x1bOB\x1bOB\r", "Connections", "zh_CN.UTF-8"),
        (b"3", "Connections", "C"),
    ):
        check_menu(sys.argv[1], keys, expected_product, locale)
