#!/usr/bin/env python3
"""Records the raw output of a full-screen program on a fixed-size pty, for terminal replay tests.

Usage: record-term.py <output> <rows> <cols> <quiet seconds> <exit keys> -- <command...>
Example: record-term.py vim.bin 24 80 1.5 ':q!\r' -- vim -u NONE -N file.txt

After the program starts, waits until output has been quiet for <quiet seconds>, sends <exit keys>
(escapes such as \r \x1b are supported) and records until it exits.
"""
import fcntl, os, pty, select, struct, sys, termios, time

def main():
    sep = sys.argv.index("--")
    out, rows, cols, quiet, quit_keys = sys.argv[1:sep]
    cmd = sys.argv[sep + 1:]
    rows, cols, quiet = int(rows), int(cols), float(quiet)
    quit_keys = quit_keys.encode().decode("unicode_escape").encode("latin-1")

    pid, fd = pty.fork()
    if pid == 0:
        os.environ.update(TERM="xterm-256color", LANG="C.UTF-8", LC_ALL="C.UTF-8", COLUMNS=str(cols), LINES=str(rows))
        os.execvp(cmd[0], cmd)
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))
    data = bytearray()
    sent = False
    last = time.time()
    deadline = time.time() + 20
    while time.time() < deadline:
        r, _, _ = select.select([fd], [], [], 0.05)
        if r:
            try:
                chunk = os.read(fd, 65536)
            except OSError:
                break
            if not chunk:
                break
            data += chunk
            last = time.time()
        elif not sent and time.time() - last > quiet:
            os.write(fd, quit_keys)
            sent = True
            last = time.time()
        elif sent and time.time() - last > 2:
            break
    try:
        os.kill(pid, 9)
    except ProcessLookupError:
        pass
    open(out, "wb").write(bytes(data))
    print(f"{out}: {len(data)} bytes")

main()
