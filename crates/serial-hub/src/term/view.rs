//! egui terminal widget: draws cells, cursor and selection; handles keyboard, IME, mouse and
//! clipboard (spec §6.2, §6.4).

use alacritty_terminal::index::Point;
use alacritty_terminal::selection::SelectionType;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::CursorShape;
use egui::{
    Align2, Color32, CursorIcon, Event, EventFilter, FontId, Pos2, Rect, Sense, Stroke, Ui, Vec2,
};

use super::core::{Size, TermCore};
use super::keys::{self, KeyAction, KeyConfig};
use super::palette::{self, Palette};

/// Distance between the text and the widget edge.
const PAD_X: f32 = 6.0;
const PAD_Y: f32 = 4.0;

/// The result of one `ui()`: data to write to the port, and size changes.
#[derive(Default)]
pub struct ViewOutput {
    /// User input (including paste), source `[USER]`.
    pub user_bytes: Vec<u8>,
    /// Automatic terminal replies, source `[TERM]`.
    pub term_bytes: Vec<u8>,
    pub resized: Option<Size>,
}

pub struct TerminalView {
    core: TermCore,
    pub font_size: f32,
    palette: Palette,
    /// Fractional lines accumulated from the scroll wheel.
    wheel_accum: f32,
    focused_once: bool,
    /// Text being composed in the input method (such as Zhuyin), not sent yet; drawn at the cursor.
    preedit: String,
    /// The title set by the board with OSC 0/2.
    title: Option<String>,
    /// When the bell (BEL) last rang, to flash the border.
    bell_at: Option<std::time::Instant>,
}

#[derive(Clone, Copy)]
struct Metrics {
    cw: f32,
    ch: f32,
    origin: Pos2,
}

impl Metrics {
    fn cell_rect(&self, row: usize, col: usize, width: usize) -> Rect {
        Rect::from_min_size(
            self.origin + Vec2::new(col as f32 * self.cw, row as f32 * self.ch),
            Vec2::new(self.cw * width as f32, self.ch),
        )
    }

    fn cell_at(&self, pos: Pos2, size: Size) -> (usize, usize, bool) {
        let rel = pos - self.origin;
        let colf = (rel.x / self.cw).max(0.0);
        let row = ((rel.y / self.ch).max(0.0) as usize).min(size.rows - 1);
        let col = (colf as usize).min(size.cols - 1);
        let right_half = colf.fract() > 0.5;
        (row, col, right_half)
    }
}

impl TerminalView {
    pub fn new(scrollback: usize, font_size: f32) -> Self {
        Self {
            core: TermCore::new(Size::DEFAULT, scrollback),
            font_size,
            palette: palette::DEFAULT,
            wheel_accum: 0.0,
            focused_once: false,
            preedit: String::new(),
            title: None,
            bell_at: None,
        }
    }

    /// Applies the terminal colors from Settings.
    pub fn set_palette(&mut self, p: Palette) {
        self.palette = p;
    }

    /// Text being composed in the input method.
    #[cfg(test)]
    pub fn preedit(&self) -> &str {
        &self.preedit
    }

    /// The terminal title set by the board (such as a shell's `user@host: ~`).
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    pub fn core(&self) -> &TermCore {
        &self.core
    }

    /// Clears the screen and scrollback (the toolbar's "Clear").
    pub fn core_clear(&mut self) {
        self.core.clear();
    }

    #[cfg(test)]
    pub fn core_mut(&mut self) -> &mut TermCore {
        &mut self.core
    }

    /// Feeds data from the port.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.core.feed(bytes);
    }

    /// Shows the terminal and handles input. `take_focus`: grab keyboard focus the first time.
    pub fn ui(&mut self, ui: &mut Ui, cfg: &KeyConfig, take_focus: bool) -> ViewOutput {
        let mut out = ViewOutput::default();
        let font = FontId::monospace(self.font_size);
        let (cw, ch) = ui.fonts_mut(|f| (f.glyph_width(&font, 'M'), f.row_height(&font)));
        let avail = ui.available_size();
        let (rect, response) =
            ui.allocate_exact_size(avail, Sense::click_and_drag() | Sense::FOCUSABLE);
        let response = response.on_hover_cursor(CursorIcon::Text);

        // Rows and columns from the available space (minus padding)
        let inner = rect.shrink2(Vec2::new(PAD_X, PAD_Y));
        let size = Size::new(
            (inner.width() / cw).floor() as usize,
            (inner.height() / ch).floor() as usize,
        );
        let ppp = ui.ctx().pixels_per_point();
        if size != self.core.size() {
            out.resized = Some(size);
        }
        self.core.resize(size, ((cw * ppp) as u16, (ch * ppp) as u16));
        let m = Metrics { cw, ch, origin: inner.min };

        // Request focus only on a real mouse click and only when not focused yet. egui treats
        // Enter/Space as a "click" on the focused widget,
        // and `request_focus()` interrupts the input method: input methods such as Chewing would be
        // reset to Chinese mode on every Enter (a reported bug).
        let pointer_click = response.clicked_by(egui::PointerButton::Primary);
        if !response.has_focus() && ((take_focus && !self.focused_once) || pointer_click) {
            response.request_focus();
            self.focused_once = true;
        }
        let focused = response.has_focus();
        if focused {
            // Tab, Esc and arrows belong to the terminal; egui must not use them to move focus
            ui.memory_mut(|mem| {
                mem.set_focus_lock_filter(
                    response.id,
                    EventFilter {
                        tab: true,
                        escape: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                    },
                )
            });
            self.handle_keyboard(ui, cfg, &mut out);
        }
        self.handle_mouse(ui, &response, &m, cfg, &mut out);
        response.context_menu(|ui| {
            if ui.add_enabled(self.core.has_selection(), egui::Button::new("Copy")).clicked() {
                if let Some(t) = self.core.selection_text() {
                    ui.ctx().copy_text(t);
                }
                ui.close();
            }
            if ui.button("Paste").clicked() {
                if let Some(t) = read_clipboard() {
                    out.user_bytes.extend(keys::paste_bytes(&t, self.core.mode(), cfg));
                }
                ui.close();
            }
            if ui.button("Clear screen").clicked() {
                self.core.clear();
                ui.close();
            }
            if ui.button("Select all").clicked() {
                let rows = self.core.size().rows;
                let cols = self.core.size().cols;
                let hist = self.core.history_size();
                self.core.scroll(hist as i32);
                self.core.start_selection(0, 0, false, SelectionType::Simple);
                self.core.scroll_to_bottom();
                self.core.update_selection(rows - 1, cols - 1, true);
                ui.close();
            }
        });

        if !out.user_bytes.is_empty() {
            // Typing scrolls back to the bottom (spec §6.2)
            self.core.scroll_to_bottom();
        }

        self.paint(ui, rect, &m, &font, focused);
        if focused && !self.preedit.is_empty() {
            self.paint_preedit(ui, &m, &font);
        }

        if let Some(t) = self.core.take_title() {
            self.title = t;
        }
        if self.core.take_bell() {
            self.bell_at = Some(std::time::Instant::now());
        }
        if let Some(t) = self.bell_at {
            // Visual bell: flash the border for 150 ms
            let flash = std::time::Duration::from_millis(150);
            if t.elapsed() < flash {
                ui.painter().rect_stroke(
                    rect.shrink(1.0),
                    0.0,
                    Stroke::new(2.0, Color32::from_rgb(0xE5, 0xB5, 0x2E)),
                    egui::StrokeKind::Inside,
                );
                ui.ctx().request_repaint_after(flash);
            } else {
                self.bell_at = None;
            }
        }

        if focused {
            let cur = self.core.cursor();
            let cr = m.cell_rect(cur.0, cur.1, 1);
            ui.ctx().output_mut(|o| {
                o.ime = Some(egui::output::IMEOutput {
                    purpose: egui::IMEPurpose::Terminal,
                    rect,
                    cursor_rect: cr,
                    should_interrupt_composition: false,
                })
            });
        }
        out.term_bytes = self.core.take_replies();
        out
    }

    fn handle_keyboard(&mut self, ui: &Ui, cfg: &KeyConfig, out: &mut ViewOutput) {
        let (events, mods) = ui.input(|i| (i.events.clone(), i.modifiers));
        let mode = self.core.mode();
        for ev in events {
            match ev {
                Event::Text(t) => {
                    // Outside macOS, Alt+letter already sent its ESC prefix through the Key event
                    if !cfg.macos && mods.alt && !mods.ctrl {
                        continue;
                    }
                    out.user_bytes.extend_from_slice(t.as_bytes());
                }
                Event::Ime(egui::ImeEvent::Preedit { text, .. }) => self.preedit = text,
                Event::Ime(egui::ImeEvent::Commit(t)) => {
                    self.preedit.clear();
                    out.user_bytes.extend_from_slice(t.as_bytes())
                }
                Event::Key { key, pressed: true, modifiers, .. } => {
                    match keys::on_key(key, modifiers, mode, self.core.has_selection(), cfg) {
                        KeyAction::Send(b) => out.user_bytes.extend(b),
                        KeyAction::Copy => self.copy(ui),
                        KeyAction::Paste => {
                            if let Some(t) = read_clipboard() {
                                out.user_bytes.extend(keys::paste_bytes(&t, mode, cfg));
                            }
                        }
                        KeyAction::Ignore => {}
                    }
                }
                // egui turns Cmd/Ctrl+C, X, V into clipboard events; map them back to terminal meaning
                // (spec §6.4).
                Event::Copy => {
                    if cfg.macos || self.core.has_selection() {
                        self.copy(ui);
                    } else if label_selection(ui) {
                        // The selection is text elsewhere on screen (such as the activity panel): let egui
                        // copy it and do not send ^C
                    } else {
                        out.user_bytes.push(0x03);
                    }
                }
                Event::Cut => {
                    if !cfg.macos && mods.ctrl {
                        out.user_bytes.push(0x18);
                    }
                }
                Event::Paste(t) => {
                    if !cfg.macos && mods.ctrl && !mods.shift {
                        // A plain Ctrl+V is the control character 0x16; pasting is Ctrl+Shift+V
                        out.user_bytes.push(0x16);
                    } else {
                        out.user_bytes.extend(keys::paste_bytes(&t, mode, cfg));
                    }
                }
                _ => {}
            }
        }
    }

    /// Draws the text being composed by the input method at the cursor: light background with an
    /// underline, full-width characters take 2 cells.
    fn paint_preedit(&self, ui: &Ui, m: &Metrics, font: &FontId) {
        let (row, col) = self.core.cursor();
        let cells = hub_core::textwidth::str_width(&self.preedit).max(1);
        let r = m.cell_rect(row, col, cells);
        let painter = ui.painter();
        painter.rect_filled(r, 0.0, Color32::from_rgb(0x3A, 0x3F, 0x4B));
        let mut x = r.left();
        for c in self.preedit.chars() {
            let w = hub_core::textwidth::char_width(c).max(1);
            let cell = Rect::from_min_size(Pos2::new(x, r.top()), Vec2::new(m.cw * w as f32, m.ch));
            painter.text(cell.center(), Align2::CENTER_CENTER, c, font.clone(), Color32::WHITE);
            x += m.cw * w as f32;
        }
        painter.line_segment(
            [Pos2::new(r.left(), r.bottom() - 1.0), Pos2::new(r.right(), r.bottom() - 1.0)],
            Stroke::new(1.0, Color32::WHITE),
        );
    }

    fn copy(&self, ui: &Ui) {
        if let Some(t) = self.core.selection_text() {
            ui.ctx().copy_text(t);
        }
    }

    fn handle_mouse(
        &mut self,
        ui: &Ui,
        response: &egui::Response,
        m: &Metrics,
        cfg: &KeyConfig,
        out: &mut ViewOutput,
    ) {
        let size = self.core.size();
        // Scroll wheel
        if response.hovered() {
            let delta = ui.input(|i| {
                i.events
                    .iter()
                    .filter_map(|e| match e {
                        Event::MouseWheel { unit, delta, .. } => Some(match unit {
                            egui::MouseWheelUnit::Point => delta.y / m.ch,
                            egui::MouseWheelUnit::Line => delta.y,
                            egui::MouseWheelUnit::Page => delta.y * size.rows as f32,
                        }),
                        _ => None,
                    })
                    .sum::<f32>()
            });
            self.wheel_accum += delta;
            let lines = self.wheel_accum.trunc() as i32;
            self.wheel_accum -= lines as f32;
            if lines != 0 {
                let mode = self.core.mode();
                if mode.contains(TermMode::ALT_SCREEN) && mode.contains(TermMode::ALTERNATE_SCROLL)
                {
                    // Full-screen programs (less, vi): the wheel becomes arrow keys
                    let key = if lines > 0 { egui::Key::ArrowUp } else { egui::Key::ArrowDown };
                    for _ in 0..lines.unsigned_abs() {
                        if let KeyAction::Send(b) =
                            keys::on_key(key, egui::Modifiers::NONE, mode, false, cfg)
                        {
                            out.user_bytes.extend(b);
                        }
                    }
                } else {
                    self.core.scroll(lines);
                }
            }
        }
        // Selection
        if let Some(pos) = response.interact_pointer_pos() {
            let (row, col, right) = m.cell_at(pos, size);
            if response.triple_clicked() {
                self.core.start_selection(row, col, false, SelectionType::Lines);
            } else if response.double_clicked() {
                self.core.start_selection(row, col, false, SelectionType::Semantic);
            } else if response.drag_started_by(egui::PointerButton::Primary) {
                self.core.start_selection(row, col, right, SelectionType::Simple);
            } else if response.dragged_by(egui::PointerButton::Primary) {
                self.core.update_selection(row, col, right);
            } else if response.clicked_by(egui::PointerButton::Primary) {
                self.core.clear_selection();
            }
        }
    }

    fn paint(&self, ui: &Ui, rect: Rect, m: &Metrics, font: &FontId, focused: bool) {
        let painter = ui.painter_at(rect);
        let pal = &self.palette;
        let default_bg = pal.bg32();
        painter.rect_filled(rect, 0.0, default_bg);

        let term = self.core.term();
        let content = term.renderable_content();
        let offset = content.display_offset as i32;
        let colors = content.colors;
        let selection = content.selection;
        let mode = content.mode;
        let cursor = content.cursor;

        // Consecutive ASCII characters in a row with the same color and style are drawn as one run;
        // other characters (CJK etc.) cell by cell.
        struct Run {
            row: usize,
            col: usize,
            text: String,
            fg: Color32,
        }
        let mut runs: Vec<Run> = Vec::new();
        let mut singles: Vec<(usize, usize, char, Color32, usize)> = Vec::new();
        let mut decorations: Vec<(usize, usize, usize, Color32, bool, bool)> = Vec::new();
        let mut cursor_char: Option<(char, Color32, usize)> = None;

        for indexed in content.display_iter {
            let cell = indexed.cell;
            let point: Point = indexed.point;
            let row = (point.line.0 + offset) as usize;
            let col = point.column.0;
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let width = if cell.flags.contains(Flags::WIDE_CHAR) { 2 } else { 1 };
            let bold = cell.flags.contains(Flags::BOLD);
            let mut fg = pal.resolve(cell.fg, colors, bold);
            let mut bg = pal.resolve(cell.bg, colors, false);
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if cell.flags.contains(Flags::DIM) {
                fg = fg.gamma_multiply(0.66);
            }
            if cell.flags.contains(Flags::HIDDEN) {
                fg = bg;
            }
            if selection.is_some_and(|s| s.contains(point)) {
                bg = pal.selection32();
            }
            if bg != default_bg {
                painter.rect_filled(m.cell_rect(row, col, width), 0.0, bg);
            }
            if point == cursor.point {
                cursor_char = Some((cell.c, bg, width));
            }
            let c = cell.c;
            let underline = cell.flags.intersects(Flags::ALL_UNDERLINES);
            let strike = cell.flags.contains(Flags::STRIKEOUT);
            if underline || strike {
                decorations.push((row, col, width, fg, underline, strike));
            }
            if c == ' ' || c == '\0' {
                // A space: end the current run, nothing to draw
                continue;
            }
            if c.is_ascii() && width == 1 {
                if let Some(r) = runs.last_mut()
                    && r.row == row
                    && r.col + r.text.len() == col
                    && r.fg == fg
                {
                    r.text.push(c);
                    continue;
                }
                runs.push(Run { row, col, text: c.to_string(), fg });
            } else {
                singles.push((row, col, c, fg, width));
            }
        }

        for r in &runs {
            painter.text(
                m.cell_rect(r.row, r.col, 1).min,
                Align2::LEFT_TOP,
                &r.text,
                font.clone(),
                r.fg,
            );
        }
        for &(row, col, c, fg, width) in &singles {
            let cell = m.cell_rect(row, col, width);
            if !draw_box_char(&painter, cell, c, fg) {
                painter.text(cell.center(), Align2::CENTER_CENTER, c, font.clone(), fg);
            }
        }
        for &(row, col, width, fg, underline, strike) in &decorations {
            let r = m.cell_rect(row, col, width);
            if underline {
                let y = r.bottom() - 1.0;
                painter.line_segment(
                    [Pos2::new(r.left(), y), Pos2::new(r.right(), y)],
                    Stroke::new(1.0, fg),
                );
            }
            if strike {
                let y = r.center().y;
                painter.line_segment(
                    [Pos2::new(r.left(), y), Pos2::new(r.right(), y)],
                    Stroke::new(1.0, fg),
                );
            }
        }

        // Cursor: shown only when not scrolled back and not hidden by the program
        if offset == 0 && mode.contains(TermMode::SHOW_CURSOR) {
            let row = (cursor.point.line.0 + offset) as usize;
            let col = cursor.point.column.0;
            let (ch, under_bg, width) = cursor_char.unwrap_or((' ', default_bg, 1));
            let r = m.cell_rect(row, col, width);
            let color = pal.cursor32();
            if !focused {
                painter.rect_stroke(
                    r.shrink(0.5),
                    0.0,
                    Stroke::new(1.0, color),
                    egui::StrokeKind::Inside,
                );
            } else {
                match cursor.shape {
                    CursorShape::Underline => {
                        painter.rect_filled(
                            Rect::from_min_max(Pos2::new(r.left(), r.bottom() - 2.0), r.max),
                            0.0,
                            color,
                        );
                    }
                    CursorShape::Beam => {
                        painter.rect_filled(
                            Rect::from_min_max(r.min, Pos2::new(r.left() + 2.0, r.bottom())),
                            0.0,
                            color,
                        );
                    }
                    CursorShape::Hidden => {}
                    _ => {
                        painter.rect_filled(r, 0.0, color);
                        if ch != ' ' && ch != '\0' {
                            painter.text(
                                r.center(),
                                Align2::CENTER_CENTER,
                                ch,
                                font.clone(),
                                under_bg,
                            );
                        }
                    }
                }
            }
        }
    }
}

/// Lines of a box drawing character in each direction: 0 none, 1 light, 2 heavy (double lines
/// are drawn heavy). Order: left, right, up, down.
fn box_lines(c: char) -> Option<[u8; 4]> {
    Some(match c {
        '─' => [1, 1, 0, 0],
        '│' => [0, 0, 1, 1],
        '┌' | '╭' => [0, 1, 0, 1],
        '┐' | '╮' => [1, 0, 0, 1],
        '└' | '╰' => [0, 1, 1, 0],
        '┘' | '╯' => [1, 0, 1, 0],
        '├' => [0, 1, 1, 1],
        '┤' => [1, 0, 1, 1],
        '┬' => [1, 1, 0, 1],
        '┴' => [1, 1, 1, 0],
        '┼' => [1, 1, 1, 1],
        '━' | '═' => [2, 2, 0, 0],
        '┃' | '║' => [0, 0, 2, 2],
        '┏' | '╔' => [0, 2, 0, 2],
        '┓' | '╗' => [2, 0, 0, 2],
        '┗' | '╚' => [0, 2, 2, 0],
        '┛' | '╝' => [2, 0, 2, 0],
        '┣' | '╠' => [0, 2, 2, 2],
        '┫' | '╣' => [2, 0, 2, 2],
        '┳' | '╦' => [2, 2, 0, 2],
        '┻' | '╩' => [2, 2, 2, 0],
        '╋' | '╬' => [2, 2, 2, 2],
        _ => return None,
    })
}

/// Box drawing and block characters are drawn by hand to fill the cell exactly, so rows join up
/// (font glyphs are usually shorter than the row height).
/// Returns false when it is not such a character and the font should draw it.
fn draw_box_char(painter: &egui::Painter, cell: Rect, c: char, color: Color32) -> bool {
    if let Some([l, r, u, d]) = box_lines(c) {
        let center = cell.center();
        let half = |w: u8| if w >= 2 { 1.0 } else { 0.5 };
        let hline = |x0: f32, x1: f32, w: u8| {
            let h = half(w);
            painter.rect_filled(
                Rect::from_min_max(Pos2::new(x0, center.y - h), Pos2::new(x1, center.y + h)),
                0.0,
                color,
            );
        };
        if l > 0 {
            hline(cell.left(), center.x + half(l), l);
        }
        if r > 0 {
            hline(center.x - half(r), cell.right(), r);
        }
        let vline = |y0: f32, y1: f32, w: u8| {
            let h = half(w);
            painter.rect_filled(
                Rect::from_min_max(Pos2::new(center.x - h, y0), Pos2::new(center.x + h, y1)),
                0.0,
                color,
            );
        };
        if u > 0 {
            vline(cell.top(), center.y + half(u), u);
        }
        if d > 0 {
            vline(center.y - half(d), cell.bottom(), d);
        }
        return true;
    }
    let (min, max) = (cell.min, cell.max);
    let mid = cell.center();
    let block = match c {
        '█' => Some((cell, 1.0)),
        '▀' => Some((Rect::from_min_max(min, Pos2::new(max.x, mid.y)), 1.0)),
        '▄' => Some((Rect::from_min_max(Pos2::new(min.x, mid.y), max), 1.0)),
        '▌' => Some((Rect::from_min_max(min, Pos2::new(mid.x, max.y)), 1.0)),
        '▐' => Some((Rect::from_min_max(Pos2::new(mid.x, min.y), max), 1.0)),
        '░' => Some((cell, 0.25)),
        '▒' => Some((cell, 0.5)),
        '▓' => Some((cell, 0.75)),
        _ => None,
    };
    if let Some((r, alpha)) = block {
        painter.rect_filled(r, 0.0, color.gamma_multiply(alpha));
        return true;
    }
    false
}

/// Some other text on screen (egui labels such as the activity panel) is selected.
fn label_selection(ui: &Ui) -> bool {
    ui.ctx().plugin::<egui::text_selection::LabelSelectionState>().lock().has_selection()
}

/// Reads the system clipboard (for Ctrl+Shift+V and paste from the context menu).
fn read_clipboard() -> Option<String> {
    arboard::Clipboard::new().ok()?.get_text().ok().filter(|t| !t.is_empty())
}
