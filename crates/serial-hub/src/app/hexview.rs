//! Hex view (spec §6.1, the toolbar's terminal/hex switch): shows the most recent raw bytes of the
//! RX buffer.

use egui::{RichText, ScrollArea, Ui};
use hub_core::board::Board;

/// Show at most this many recent bytes.
const HEX_WINDOW: usize = 256 * 1024;
const PER_ROW: usize = 16;

/// One row: absolute position (cursor), 16 bytes in hex, printable characters.
pub fn format_row(offset: u64, bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(PER_ROW * 3 + 1);
    for i in 0..PER_ROW {
        if i == 8 {
            hex.push(' ');
        }
        match bytes.get(i) {
            Some(b) => hex.push_str(&format!("{b:02X} ")),
            None => hex.push_str("   "),
        }
    }
    let ascii: String =
        bytes.iter().map(|&b| if (0x20..0x7F).contains(&b) { b as char } else { '.' }).collect();
    format!("{offset:010X}  {hex} |{ascii}|")
}

pub fn show(ui: &mut Ui, board: &Board) {
    let chunk = board.tail(HEX_WINDOW);
    // Rows align to multiples of 16 so positions are easy to read
    let aligned_start = chunk.start - chunk.start % PER_ROW as u64;
    let skip = (aligned_start + PER_ROW as u64 - chunk.start) % PER_ROW as u64;
    let data = &chunk.data[skip as usize..];
    let base = chunk.start + skip;
    let rows = data.len().div_ceil(PER_ROW);
    let font = egui::TextStyle::Monospace;
    let row_h = ui.text_style_height(&font);
    ui.label(
        RichText::new(format!(
            "{} bytes received, showing the last {} (positions count from program start)",
            chunk.next,
            data.len()
        ))
        .weak(),
    );
    ui.separator();
    ScrollArea::both().stick_to_bottom(true).auto_shrink(false).show_rows(
        ui,
        row_h,
        rows,
        |ui, range| {
            for r in range {
                let start = r * PER_ROW;
                let end = (start + PER_ROW).min(data.len());
                ui.label(
                    RichText::new(format_row(base + start as u64, &data[start..end])).monospace(),
                );
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_layout() {
        let row = format_row(0x20, b"U-Boot 2025.01\r\n");
        assert_eq!(
            row,
            "0000000020  55 2D 42 6F 6F 74 20 32  30 32 35 2E 30 31 0D 0A  |U-Boot 2025.01..|"
        );
        let short = format_row(0, b"=> ");
        assert!(short.starts_with("0000000000  3D 3E 20    "));
        assert!(short.ends_with("|=> |"));
    }
}
