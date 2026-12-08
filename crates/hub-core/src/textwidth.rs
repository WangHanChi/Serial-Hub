//! Display width on a terminal: full-width characters (CJK, full-width punctuation) take 2 cells.

/// Cells a character takes on a monospace terminal (0, 1 or 2). Covers the common CJK ranges;
/// not a complete implementation of Unicode East Asian Width.
pub fn char_width(c: char) -> usize {
    let u = c as u32;
    if u == 0 || c.is_control() {
        return 0;
    }
    // Combining characters
    if (0x0300..=0x036F).contains(&u) || (0x200B..=0x200F).contains(&u) {
        return 0;
    }
    let wide = matches!(u,
        0x1100..=0x115F
        | 0x2E80..=0x303E
        | 0x3041..=0x33FF
        | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xA000..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1F64F
        | 0x1F900..=0x1F9FF
        | 0x20000..=0x3FFFD);
    if wide { 2 } else { 1 }
}

pub fn str_width(s: &str) -> usize {
    s.chars().map(char_width).sum()
}

/// Pads with spaces to a display width (left-aligned).
pub fn pad_right(s: &str, width: usize) -> String {
    let w = str_width(s);
    let mut out = s.to_string();
    out.extend(std::iter::repeat_n(' ', width.saturating_sub(w)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths() {
        assert_eq!(str_width("abc"), 3);
        assert_eq!(str_width("序號"), 4);
        assert_eq!(str_width("USB 位置"), 8);
        assert_eq!(str_width("（無）"), 6);
        assert_eq!(pad_right("類型", 6), "類型  ");
    }
}
