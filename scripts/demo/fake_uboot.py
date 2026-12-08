#!/usr/bin/env python3
"""Fake board: simulates U-Boot and the Linux shell after boot on a pty, for demos, screenshots
and manual tests.

Started by scripts/demo/run-demo.sh through socat; stdin/stdout is the board's UART.

- Boot messages → the `Hit any key to stop autoboot` countdown (digits overwritten with Backspace,
  like real U-Boot)
- Any key during the countdown stops at `=> `; commands: help, version, printenv [var], setenv,
  bootmenu, dfu, boot, reset
- When the countdown ends (or on boot) it "boots" Linux with the prompt `# `; commands: uname -a,
  cat /proc/version,
  resize (asks the terminal size with ESC[6n), reset (back to U-Boot)
"""
import os
import select
import sys
import termios
import time
import tty

ENV = {
    "arch": "arm",
    "baudrate": "115200",
    "board": "evb01",
    "board_desc": "demo board A (UTF-8: 中文)",
    "bootcmd": "run mmcboot",
    "bootdelay": "3",
    "dfu_alt_info": "loader raw 0 0x10000 mmcpart 1;fdt part 2 1;rootfs part 2 7",
    "stdin": "serial@f0290000",
}


def out(s):
    os.write(1, s.encode() if isinstance(s, str) else s)


def read_key(timeout=None):
    r, _, _ = select.select([0], [], [], timeout)
    if not r:
        return None
    try:
        data = os.read(0, 64)
    except OSError:
        data = b""
    if not data:
        # The other end (socat) is gone: exit instead of spinning on EOF
        sys.exit(0)
    return data


HISTORY = []


def read_line(prompt):
    """Line editing, printed the way U-Boot's cread_line (common/cli_readline.c) does:

    - ← → move the cursor (left sends `\\b`, right reprints the character); Home/End and Ctrl+A/E too
    - Typing in the middle inserts; Backspace and Delete reprint the rest, print a space to clear the
  last cell and move back
    - ↑ ↓ recall history; Tab only rings the bell
    """
    out(prompt)
    buf = []
    cur = 0
    pos = len(HISTORY)
    esc = ""  # the ESC sequence being received

    def back(n):
        if n > 0:
            out("\b" * n)

    def replace_line(text):
        nonlocal buf, cur
        back(cur)
        out(" " * len(buf))
        back(len(buf))
        buf = list(text)
        cur = len(buf)
        out(text)

    def delete_at(i):
        nonlocal cur
        del buf[i]
        tail = "".join(buf[i:])
        out(tail + " ")
        back(len(tail) + 1)

    while True:
        data = read_key()
        if data is None:
            continue
        for ch in data.decode(errors="replace"):
            if esc:
                esc += ch
                if len(esc) == 2 and ch not in "[O":
                    esc = ""  # ESC followed by a plain character: drop it
                    continue
                if len(esc) > 2 and "\x40" <= ch <= "\x7e":
                    seq, esc = esc[2:], ""
                    if seq == "A" or seq == "B":
                        if not HISTORY:
                            out("\x07")
                            continue
                        pos = max(0, pos - 1) if seq == "A" else min(len(HISTORY), pos + 1)
                        replace_line(HISTORY[pos] if pos < len(HISTORY) else "")
                    elif seq == "D":
                        if cur > 0:
                            cur -= 1
                            back(1)
                    elif seq == "C":
                        if cur < len(buf):
                            out(buf[cur])
                            cur += 1
                    elif seq in ("H", "1~", "7~"):
                        back(cur)
                        cur = 0
                    elif seq in ("F", "4~", "8~"):
                        out("".join(buf[cur:]))
                        cur = len(buf)
                    elif seq == "3~":
                        if cur < len(buf):
                            delete_at(cur)
                    else:
                        out("\x07")
                continue
            if ch in "\r\n":
                out("\r\n")
                line = "".join(buf)
                if line.strip():
                    HISTORY.append(line)
                return line
            if ch in "\x7f\x08":
                if cur > 0:
                    cur -= 1
                    back(1)
                    delete_at(cur)
            elif ch == "\x03":
                out("^C\r\n")
                return ""
            elif ch == "\x01":
                back(cur)
                cur = 0
            elif ch == "\x05":
                out("".join(buf[cur:]))
                cur = len(buf)
            elif ch == "\x1b":
                esc = ch
            elif ch == "\t":
                out("\x07")
            elif ch >= " ":
                buf.insert(cur, ch)
                tail = "".join(buf[cur:])
                out(tail)
                cur += 1
                back(len(tail) - 1)


def boot_banner():
    out("\r\n\r\nU-Boot 2025.01 (Nov 28 2026 - 18:22:10 +0800)\r\n\r\n")
    for line in [
        "Model: Example ARM64 EVB",
        "DRAM:  1 GiB",
        "Core:  92 devices, 21 uclasses, devicetree: separate",
        "MMC:   mmc@f0510000: 0, mmc@f0520000: 2",
        "Loading Environment from MMC... OK",
        "In:    serial@f0290000",
        "Out:   serial@f0290000",
        "Err:   serial@f0290000",
        "Net:   No ethernet found.",
    ]:
        out(line + "\r\n")
        time.sleep(0.05)


def autoboot():
    """Returns True if a key interrupted it (stopping in U-Boot)."""
    delay = int(os.environ.get("FAKE_BOOTDELAY", ENV.get("bootdelay", "3")))
    out(f"Hit any key to stop autoboot: {delay:2d} ")
    for n in range(delay, 0, -1):
        end = time.time() + 1
        while time.time() < end:
            if read_key(end - time.time()):
                out(f"\b\b\b{0:2d} \r\n")
                return True
        out(f"\b\b\b{n - 1:2d} ")
    out("\r\n")
    return False


def bootmenu():
    items = ["Boot Linux (mmc 2)", "Enter DFU mode (dfu 0 mmc 2)", "U-Boot console"]
    sel = 0

    def draw():
        out("\x1b[?25l\x1b[2J\x1b[1;1H  *** U-Boot Boot Menu ***\r\n\r\n")
        for i, e in enumerate(items):
            out(f"\x1b[{3 + i};1H")
            out(f"\x1b[7m     {e}\x1b[0m" if i == sel else f"     {e}")
        out(f"\x1b[{4 + len(items)};1H  Press UP/DOWN to move, ENTER to select, ESC to quit")

    draw()
    while True:
        k = read_key()
        if not k:
            continue
        if k in (b"\x1b[A", b"\x1bOA"):
            sel = (sel - 1) % len(items)
        elif k in (b"\x1b[B", b"\x1bOB"):
            sel = (sel + 1) % len(items)
        elif k in (b"\r", b"\n"):
            out("\x1b[2J\x1b[1;1H\x1b[?25h")
            return sel
        elif k == b"\x1b":
            out("\x1b[2J\x1b[1;1H\x1b[?25h")
            return 2
        draw()


def dfu():
    out("#\r\n")
    while True:
        k = read_key()
        if k and b"\x03" in k:
            out("Ctrl+C to exit ...\r\n")
            return


def uboot_shell():
    while True:
        line = read_line("=> ").strip()
        if not line:
            continue
        cmd, *args = line.split()
        if cmd == "help":
            for h in ["boot      - boot default", "bootmenu  - ANSI terminal bootmenu",
                      "dfu       - Device Firmware Upgrade", "printenv  - print environment variables",
                      "reset     - Perform RESET of the CPU", "setenv    - set environment variables",
                      "version   - print monitor, compiler and linker version"]:
                out(h + "\r\n")
        elif cmd == "version":
            out("U-Boot 2025.01 (Nov 28 2026 - 18:22:10 +0800)\r\n\r\narm-linux-gnueabihf-gcc 13.2.0\r\n")
        elif cmd == "printenv":
            keys = args or sorted(ENV)
            for k in keys:
                if k in ENV:
                    out(f"{k}={ENV[k]}\r\n")
                else:
                    out(f'## Error: "{k}" not defined\r\n')
            if not args:
                out(f"\r\nEnvironment size: {sum(len(k) + len(v) + 2 for k, v in ENV.items())}/65532 bytes\r\n")
        elif cmd == "setenv" and args:
            if len(args) == 1:
                ENV.pop(args[0], None)
            else:
                ENV[args[0]] = " ".join(args[1:])
        elif cmd == "bootmenu":
            choice = bootmenu()
            if choice == 0:
                return "boot"
            if choice == 1:
                dfu()
        elif cmd == "dfu":
            dfu()
        elif cmd == "boot":
            return "boot"
        elif cmd == "reset":
            out("resetting ...\r\n")
            return "reset"
        else:
            out(f"Unknown command '{cmd}' - try 'help'\r\n")


def linux():
    out("Starting kernel ...\r\n\r\n")
    for i, line in enumerate([
        "Booting Linux on physical CPU 0x0",
        "Linux version 6.6.32 (builder@ci) (arm-linux-gnueabihf-gcc 13.2.0) #1 SMP PREEMPT",
        "CPU: ARMv7 Processor [410fc075] revision 5 (ARMv7), cr=10c5387d",
        "Machine model: Example ARM64 EVB",
        "Memory: 1012345K/1048576K available",
        "mmcblk2: mmc2:0001 8GTF4R 7.28 GiB",
        "EXT4-fs (mmcblk2p7): mounted filesystem with ordered data mode",
        "Run /sbin/init as init process",
    ]):
        out(f"[{i * 0.137:12.6f}] {line}\r\n")
        time.sleep(0.03)
    out("\r\nWelcome to Buildroot\r\nbuildroot login: ")
    read_line("")
    while True:
        line = read_line("# ").strip()
        if not line:
            continue
        if line == "uname -a":
            out("Linux buildroot 6.6.32 #1 SMP PREEMPT armv7l GNU/Linux\r\n")
        elif line == "cat /proc/version":
            out("Linux version 6.6.32 (builder@ci) (arm-linux-gnueabihf-gcc 13.2.0) #1 SMP PREEMPT\r\n")
        elif line == "resize":
            # Like busybox resize: move the cursor to the far bottom right, then ask for its position
            out("\x1b7\x1b[999;999H\x1b[6n\x1b8")
            data = b""
            end = time.time() + 1
            while time.time() < end and not data.endswith(b"R"):
                k = read_key(end - time.time())
                if k:
                    data += k
            if data.startswith(b"\x1b[") and data.endswith(b"R"):
                rows, cols = data[2:-1].decode().split(";")
                out(f"COLUMNS={cols};LINES={rows};export COLUMNS LINES;\r\n")
            else:
                out("resize: no response\r\n")
        elif line == "reset":
            out("reboot: Restarting system\r\n")
            return
        else:
            out(f"-sh: {line.split()[0]}: not found\r\n")


def main():
    if os.isatty(0):
        tty.setraw(0, termios.TCSANOW)
    while True:
        boot_banner()
        stopped = autoboot()
        action = uboot_shell() if stopped else "boot"
        if action == "boot":
            linux()


if __name__ == "__main__":
    try:
        main()
    except (KeyboardInterrupt, OSError):
        sys.exit(0)
