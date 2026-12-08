# Terminal replay recordings

The tests in `src/term/replay.rs` feed these raw outputs into the terminal core and check the
screen cells.

| File | Source | What it checks |
| --- | --- | --- |
| `vim.bin` | `vim -u NONE uboot-notes.txt` (80×24) recorded with `scripts/dev/record-term.py` | alternate screen, full-width CJK, status line |
| `top.bin` | `top` (80×24), user and program names replaced with generic ones | cursor positioning, bold, line clearing, application cursor mode |
| `whiptail.bin` | `whiptail --menu` in a UTF-8 locale | UTF-8 box drawing, colors, inverse selection |
| `whiptail-acs.bin` | same, with `LANG=C TERM=vt100` | DEC line drawing set (`ESC)0` + SO/SI), as when running `menuconfig` on a board |
| `uboot-boot.bin` | synthesized in U-Boot's `autoboot.c` format | countdown overwritten with Backspace, the `=> ` prompt |
| `uboot-bootmenu.bin` | synthesized in U-Boot's `bootmenu.c` format | clear screen, cursor positioning, inverse selection |

`uboot-notes.txt` is deliberately in Chinese to exercise full-width characters. The two U-Boot
files are synthesized; recordings from real hardware are still to be added.
