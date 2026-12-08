//! Feeds recorded output of full-screen programs into the terminal core and checks the screen
//! cells (`tests/fixtures/README.md`).

use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;

use super::core::{Size, TermCore};

const VIM: &[u8] = include_bytes!("../../tests/fixtures/vim.bin");
const TOP: &[u8] = include_bytes!("../../tests/fixtures/top.bin");
const WHIPTAIL: &[u8] = include_bytes!("../../tests/fixtures/whiptail.bin");
const WHIPTAIL_ACS: &[u8] = include_bytes!("../../tests/fixtures/whiptail-acs.bin");
const UBOOT_BOOT: &[u8] = include_bytes!("../../tests/fixtures/uboot-boot.bin");
const UBOOT_MENU: &[u8] = include_bytes!("../../tests/fixtures/uboot-bootmenu.bin");
const NOTES: &str = include_str!("../../tests/fixtures/uboot-notes.txt");

fn replay(data: &[u8], chunk: usize) -> TermCore {
    let mut t = TermCore::new(Size::new(80, 24), 1000);
    for c in data.chunks(chunk) {
        t.feed(c);
    }
    t
}

/// Replays only up to the last occurrence of `pat` (such as the sequence leaving the alternate
/// screen when the program exits).
fn until_last<'a>(data: &'a [u8], pat: &[u8]) -> &'a [u8] {
    match data.windows(pat.len()).rposition(|w| w == pat) {
        Some(i) => &data[..i],
        None => panic!("{:?} not found in the recording", String::from_utf8_lossy(pat)),
    }
}

/// Replays only from after the first occurrence of `pat`.
fn through_first<'a>(data: &'a [u8], pat: &[u8]) -> &'a [u8] {
    match data.windows(pat.len()).position(|w| w == pat) {
        Some(i) => &data[..i + pat.len()],
        None => panic!("{:?} not found in the recording", String::from_utf8_lossy(pat)),
    }
}

fn until_alt_exit(data: &[u8]) -> &[u8] {
    until_last(data, b"\x1b[?1049l")
}

/// However the data is chunked, the screen must be the same (handling of split sequences).
fn screen_any_chunking(data: &[u8]) -> (TermCore, Vec<String>) {
    let whole = replay(data, data.len().max(1));
    let expected = whole.screen_text();
    for n in [1, 3, 7, 64, 4096] {
        assert_eq!(replay(data, n).screen_text(), expected, "screen differs with {n}-byte chunks");
    }
    (whole, expected)
}

fn dump(screen: &[String]) -> String {
    screen.iter().enumerate().map(|(i, l)| format!("{i:2}|{l}\n")).collect()
}

fn row_flags(t: &TermCore, row: usize, col: usize) -> Flags {
    t.term().grid()[Line(row as i32)][Column(col)].flags
}

#[test]
fn vim_shows_file_tildes_and_status_line() {
    // vim first prints the file name message on the last row
    let (_, s) = screen_any_chunking(through_first(VIM, b"236B"));
    assert_eq!(s[23], "\"uboot-notes.txt\" 5L, 236B", "{}", dump(&s));
    // The full screen before the user types `:q!`
    let (_, s) = screen_any_chunking(until_last(VIM, b"\x1b[24;1H:q!"));
    let lines: Vec<&str> = NOTES.lines().collect();
    for (i, l) in lines.iter().enumerate() {
        assert_eq!(s[i], *l, "row {i}\n{}", dump(&s));
    }
    for (i, row) in s.iter().enumerate().take(23).skip(lines.len()) {
        assert_eq!(row, "~", "row {i} should be ~\n{}", dump(&s));
    }
}

#[test]
fn top_layout_and_reverse_header() {
    // On exit top moves the cursor to the bottom and prints a newline (scrolling), so replay only
    // up to the exit sequence
    let (t, s) = screen_any_chunking(until_last(TOP, b"\x1b[?1l\x1b>"));
    assert!(s[0].starts_with("top - "), "{}", dump(&s));
    assert!(s[1].starts_with("Tasks:"), "{}", dump(&s));
    let header =
        s.iter().position(|l| l.contains("PID") && l.contains("USER") && l.contains("COMMAND"));
    let header = header.unwrap_or_else(|| panic!("column header not found\n{}", dump(&s)));
    assert!(row_flags(&t, header, 2).contains(Flags::INVERSE), "the header row should be inverse");
    // Below the column header is the process list, filling up to the last row
    assert!(s[header + 1].contains("root") || s[header + 1].contains("devusr"), "{}", dump(&s));
}

fn check_whiptail(s: &[String]) {
    let all = s.join("\n");
    for want in
        ["Serial Hub", "Select boot mode", "Normal boot", "DFU mode (dfu 0 mmc 2)", "Recovery"]
    {
        assert!(all.contains(want), "missing \"{want}\"\n{}", dump(s));
    }
    // Box corners and edges
    for c in ['┌', '┐', '└', '┘', '─', '│'] {
        assert!(all.contains(c), "missing box character {c}\n{}", dump(s));
    }
    // DEC line drawing characters must not show up as raw letters
    assert!(
        !all.contains("lqqq") && !all.contains("qqqk"),
        "line drawing set not translated\n{}",
        dump(s)
    );
}

#[test]
fn whiptail_utf8_box() {
    let (_, s) = screen_any_chunking(until_alt_exit(WHIPTAIL));
    check_whiptail(&s);
}

#[test]
fn whiptail_dec_line_drawing_like_menuconfig_on_board() {
    let (_, s) = screen_any_chunking(WHIPTAIL_ACS);
    check_whiptail(&s);
}

#[test]
fn uboot_countdown_overwrites_digits() {
    let (t, s) = screen_any_chunking(UBOOT_BOOT);
    assert!(s.iter().any(|l| l == "Hit any key to stop autoboot:  0"), "{}", dump(&s));
    assert!(s.iter().any(|l| l.starts_with("dfu_alt_info=loader raw 0 0x10000")), "{}", dump(&s));
    let last = s.iter().rposition(|l| !l.is_empty()).unwrap();
    assert_eq!(s[last], "=>");
    assert_eq!(t.cursor(), (last, 3), "the cursor should be after the prompt");
}

#[test]
fn uboot_bootmenu_highlight() {
    let (t, s) = screen_any_chunking(UBOOT_MENU);
    assert_eq!(s[0], "  *** U-Boot Boot Menu ***");
    assert_eq!(s[2], "     Boot Linux (mmc 2)");
    assert_eq!(s[3], "     Enter DFU mode (dfu 0 mmc 2)");
    assert!(s[6].starts_with("  Press UP/DOWN"));
    assert!(row_flags(&t, 3, 6).contains(Flags::INVERSE), "the selected item should be inverse");
    assert!(!row_flags(&t, 2, 6).contains(Flags::INVERSE), "unselected items are not inverse");
    assert!(
        !t.mode().contains(alacritty_terminal::term::TermMode::SHOW_CURSOR),
        "the menu hides the cursor"
    );
}
