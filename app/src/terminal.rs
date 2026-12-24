//! Native terminal surface. Escape sequences only alter the local vt100 grid.
//! Clipboard access is limited to explicit user actions.
use eframe::egui::{self, Color32, Event, EventFilter, FontId, Key, Modifiers, Rect, Sense, vec2};
use serde_json::{Value, json};
use vt100::Color;

const BG: Color32 = Color32::from_rgb(14, 20, 34);
const FG: Color32 = Color32::from_rgb(219, 228, 245);
const ACCENT: Color32 = Color32::from_rgb(99, 212, 190);
type Cell = (u16, u16);

pub struct Terminal {
    parser: vt100::Parser,
    selection: Option<(Cell, Cell)>,
    first: bool,
    transcript: Option<String>,
    command: String,
    drag_remainder: f32,
}

impl Default for Terminal {
    fn default() -> Self {
        Self {
            parser: vt100::Parser::new(24, 80, 2000),
            selection: None,
            first: true,
            transcript: None,
            command: String::new(),
            drag_remainder: 0.,
        }
    }
}

fn color(c: Color, default: Color32, bold: bool) -> Color32 {
    const ANSI: [[u8; 3]; 16] = [
        [35, 42, 60],
        [239, 104, 121],
        [83, 208, 161],
        [238, 189, 90],
        [109, 153, 252],
        [191, 138, 246],
        [71, 198, 217],
        [216, 224, 241],
        [116, 134, 168],
        [255, 151, 151],
        [126, 240, 172],
        [255, 221, 127],
        [157, 194, 255],
        [220, 178, 255],
        [127, 234, 242],
        [255, 255, 255],
    ];
    match c {
        Color::Default => default,
        Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
        Color::Idx(i @ 0..=15) => {
            let [r, g, b] = ANSI[usize::from(if i < 8 && bold { i + 8 } else { i })];
            Color32::from_rgb(r, g, b)
        }
        Color::Idx(i @ 16..=231) => {
            let n = i - 16;
            let unit = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
            Color32::from_rgb(unit(n / 36), unit(n / 6 % 6), unit(n % 6))
        }
        Color::Idx(i) => Color32::from_gray(8 + (i - 232) * 10),
    }
}

fn key_sequence(key: Key, m: Modifiers, application: bool) -> Option<String> {
    if m.ctrl && !m.alt {
        let name = key.name().as_bytes();
        if name.len() == 1 && name[0].is_ascii_alphabetic() {
            return Some(char::from(name[0] & 31).to_string());
        }
    }
    let seq = match key {
        Key::Enter => "\r",
        Key::Backspace => "\x7f",
        Key::Escape => "\x1b",
        Key::Tab if m.shift => "\x1b[Z",
        Key::Tab => "\t",
        Key::Delete => "\x1b[3~",
        Key::Insert => "\x1b[2~",
        Key::ArrowUp | Key::ArrowDown | Key::ArrowRight | Key::ArrowLeft | Key::Home | Key::End => {
            let suffix = match key {
                Key::ArrowUp => "A",
                Key::ArrowDown => "B",
                Key::ArrowRight => "C",
                Key::ArrowLeft => "D",
                Key::Home => "H",
                _ => "F",
            };
            let modifier = 1 + u8::from(m.shift) + 2 * u8::from(m.alt) + 4 * u8::from(m.ctrl);
            return Some(if modifier > 1 {
                format!("\x1b[1;{modifier}{suffix}")
            } else if application {
                format!("\x1bO{suffix}")
            } else {
                format!("\x1b[{suffix}")
            });
        }
        Key::PageUp => "\x1b[5~",
        Key::PageDown => "\x1b[6~",
        Key::F1 => "\x1bOP",
        Key::F2 => "\x1bOQ",
        Key::F3 => "\x1bOR",
        Key::F4 => "\x1bOS",
        Key::F5 => "\x1b[15~",
        Key::F6 => "\x1b[17~",
        Key::F7 => "\x1b[18~",
        Key::F8 => "\x1b[19~",
        Key::F9 => "\x1b[20~",
        Key::F10 => "\x1b[21~",
        Key::F11 => "\x1b[23~",
        Key::F12 => "\x1b[24~",
        _ => return None,
    };
    Some(seq.into())
}

impl Terminal {
    pub fn feed(&mut self, data: &[u8]) {
        self.transcript = None;
        self.parser.process(data);
    }

    /// Keep the last output selectable without resizing or writing to a closed PTY.
    pub(super) fn transcript(&mut self) -> &str {
        self.transcript.get_or_insert_with(|| {
            let screen = self.parser.screen_mut();
            let (rows, cols) = screen.size();
            let previous = screen.scrollback();
            screen.set_scrollback(usize::MAX);
            let mut remaining = screen.scrollback();
            let mut text = String::new();
            while remaining > 0 {
                let count = remaining.min(usize::from(rows));
                for row in screen.rows(0, cols).take(count) {
                    text.push_str(&row);
                    text.push('\n');
                }
                remaining -= count;
                screen.set_scrollback(remaining);
            }
            text.push_str(&screen.contents());
            screen.set_scrollback(previous);
            text
        })
    }

    fn scroll(&mut self, delta: isize) {
        let now = self.parser.screen().scrollback();
        self.parser
            .screen_mut()
            .set_scrollback(now.saturating_add_signed(delta));
        self.selection = None;
    }

    fn keyboard(&mut self, ui: &egui::Ui, rows: u16) -> String {
        let mut out = String::new();
        for event in ui.input(|i| i.events.clone()) {
            match event {
                Event::Text(s) => out.push_str(&s),
                Event::Paste(s) => {
                    if self.parser.screen().bracketed_paste() {
                        out.push_str("\x1b[200~");
                        out.push_str(&s.replace('\x1b', ""));
                        out.push_str("\x1b[201~");
                    } else {
                        out.push_str(&s.replace("\r\n", "\n").replace('\n', "\r"));
                    }
                }
                Event::Copy => {
                    if let Some(((r, c), (rr, cc))) = self.selection {
                        ui.ctx()
                            .copy_text(self.parser.screen().contents_between(r, c, rr, cc + 1));
                    } else {
                        out.push('\x03');
                    }
                }
                Event::Cut => out.push('\x18'),
                Event::Key {
                    key,
                    modifiers,
                    pressed: true,
                    ..
                } => {
                    if modifiers.shift && matches!(key, Key::PageUp | Key::PageDown) {
                        self.scroll(rows as isize * if key == Key::PageUp { 1 } else { -1 });
                    } else if let Some(seq) =
                        key_sequence(key, modifiers, self.parser.screen().application_cursor())
                    {
                        out.push_str(&seq);
                    }
                }
                _ => {}
            }
        }
        if !out.is_empty() {
            self.parser.screen_mut().set_scrollback(0);
            self.selection = None;
        }
        out
    }

    fn submit(&mut self, key: Key, mods: Modifiers) -> String {
        let mut data = String::new();
        if matches!(key, Key::Enter | Key::Tab) {
            data = std::mem::take(&mut self.command);
            // Pasted text must not introduce additional commands or control sequences.
            data.retain(|c| !c.is_control());
        } else if key == Key::C && mods.ctrl {
            self.command.clear();
        }
        if let Some(seq) = key_sequence(key, mods, self.parser.screen().application_cursor()) {
            data.push_str(&seq);
        }
        self.parser.screen_mut().set_scrollback(0);
        self.selection = None;
        data
    }

    fn touch_input(&mut self, ui: &mut egui::Ui) -> Option<String> {
        use egui::{Button, RichText, TextEdit};
        let mut pressed = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.;
            ui.spacing_mut().button_padding = vec2(2., 4.);
            let keys = [
                ("Ctrl+C", Key::C, Modifiers::CTRL),
                ("Ctrl+D", Key::D, Modifiers::CTRL),
                ("Tab", Key::Tab, Modifiers::NONE),
                ("Échap", Key::Escape, Modifiers::NONE),
                ("Haut", Key::ArrowUp, Modifiers::NONE),
                ("Bas", Key::ArrowDown, Modifiers::NONE),
            ];
            let width = (ui.available_width() - 20.) / keys.len() as f32;
            for (name, key, mods) in keys {
                let button = Button::new(RichText::new(name).size(12.)).truncate();
                if ui.add_sized(vec2(width, 40.), button).clicked() {
                    pressed = Some((key, mods));
                }
            }
        });
        ui.horizontal(|ui| {
            let width = ui.available_width() - ui.spacing().item_spacing.x - 78.;
            let edit = ui.add(
                TextEdit::singleline(&mut self.command)
                    .hint_text("Commande")
                    .font(egui::TextStyle::Monospace)
                    .margin(egui::Margin::symmetric(8, 8))
                    .min_size(vec2(width, 42.))
                    .desired_width(width - 16.)
                    .char_limit(65536),
            );
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            let send = Button::new(RichText::new("Envoyer").color(Color32::WHITE))
                .fill(super::visuals::BLUE);
            if ui.add_sized(vec2(78., 42.), send).clicked() || enter {
                pressed = Some((Key::Enter, Modifiers::NONE));
            }
            if pressed.is_some() {
                edit.request_focus();
            }
        });
        pressed.map(|(key, mods)| self.submit(key, mods))
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) -> Vec<(&'static str, Value)> {
        let mut actions = vec![];
        let touch = cfg!(target_os = "android") || ui.ctx().content_rect().width() < 900.;
        let font = FontId::monospace(if touch { 12. } else { 14. });
        let step =
            ui.fonts_mut(|f| vec2(f.glyph_width(&font, 'M'), f.row_height(&font).ceil() + 2.0));
        let mut size = ui.available_size();
        if touch {
            size.y = (size.y - 82. - 2. * ui.spacing().item_spacing.y).max(44.);
        }
        let (outer, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let area = outer.shrink(if touch { 6. } else { 12. });
        let cols = ((area.width() / step.x) as u16).clamp(2, 500);
        let rows = ((area.height() / step.y) as u16).clamp(2, 240);
        if (rows, cols) != self.parser.screen().size() {
            self.parser.screen_mut().set_size(rows, cols);
            self.selection = None;
            actions.push(("terminalResize", json!({"cols":cols,"rows":rows})));
        }
        if !touch && (self.first || response.clicked() || response.drag_started()) {
            response.request_focus();
            self.first = false;
        }
        if response.clicked() {
            self.selection = None;
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
            let lines = ui.input(|i| (i.raw_scroll_delta.y / step.y).round()) as isize;
            if lines != 0 && !self.parser.screen().alternate_screen() {
                self.scroll(lines);
            }
        }
        if touch && response.dragged() && !self.parser.screen().alternate_screen() {
            self.drag_remainder += response.drag_delta().y;
            let lines = (self.drag_remainder / step.y) as isize;
            if lines != 0 {
                self.drag_remainder -= lines as f32 * step.y;
                self.scroll(lines);
            }
        } else if response.drag_stopped() {
            self.drag_remainder = 0.;
        } else if !touch
            && response.dragged()
            && let Some((start, end)) =
                ui.input(|i| i.pointer.press_origin().zip(i.pointer.interact_pos()))
        {
            let at = |p: egui::Pos2| {
                let v = p - area.min;
                (
                    ((v.y / step.y) as u16).min(rows - 1),
                    ((v.x / step.x) as u16).min(cols - 1),
                )
            };
            let (a, b) = (at(start), at(end));
            self.selection = Some((a.min(b), a.max(b)));
        }
        if !touch && response.has_focus() {
            ui.memory_mut(|mem| {
                mem.set_focus_lock_filter(
                    response.id,
                    EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    },
                )
            });
            let data = self.keyboard(ui, rows);
            if !data.is_empty() {
                actions.push(("terminalWrite", json!({"data":data})));
            }
        }
        let painter = ui.painter_at(outer);
        painter.rect_filled(outer, 9, BG);
        let screen = self.parser.screen();
        let cursor =
            ((touch || response.has_focus()) && !screen.hide_cursor() && screen.scrollback() == 0)
                .then(|| screen.cursor_position());
        for row in 0..rows {
            for col in 0..cols {
                let Some(cell) = screen.cell(row, col) else {
                    continue;
                };
                let selected = self
                    .selection
                    .is_some_and(|(a, b)| a <= (row, col) && (row, col) <= b);
                let mut fg = color(cell.fgcolor(), FG, cell.bold());
                let mut bg = color(cell.bgcolor(), BG, false);
                if cell.inverse() {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if selected {
                    bg = Color32::from_rgb(54, 85, 136);
                }
                if cell.dim() {
                    fg = fg.gamma_multiply(0.65);
                }
                let draw_cursor = cursor == Some((row, col));
                if !draw_cursor && !cell.has_contents() && bg == BG && !cell.underline() {
                    continue;
                }
                let pos = area.min + vec2(f32::from(col) * step.x, f32::from(row) * step.y);
                let rect = Rect::from_min_size(pos, step);
                if bg != BG {
                    painter.rect_filled(rect, 0, bg);
                }
                if cell.has_contents() {
                    painter.text(
                        pos,
                        egui::Align2::LEFT_TOP,
                        cell.contents(),
                        font.clone(),
                        fg,
                    );
                }
                if cell.underline() || draw_cursor {
                    let stroke = if draw_cursor {
                        (2.0, ACCENT)
                    } else {
                        (1.0, fg)
                    };
                    painter.hline(rect.x_range(), rect.bottom() - 1.0, stroke);
                }
            }
        }
        if touch && let Some(data) = self.touch_input(ui) {
            actions.push(("terminalWrite", json!({"data":data})));
        }
        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_terminal_waits_for_enter_or_explicit_send() {
        let ctx = egui::Context::default();
        let mut term = Terminal::default();
        let mut frame = |events: Vec<Event>| {
            let mut writes = vec![];
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(320., 226.))),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    for (op, payload) in term.ui(ui) {
                        if op == "terminalWrite" {
                            writes.push(payload["data"].as_str().unwrap().to_owned());
                        }
                    }
                });
            });
            writes
        };
        let tap = |x| {
            let pos = egui::pos2(x, 197.);
            let button = |pressed| Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            vec![Event::PointerMoved(pos), button(true), button(false)]
        };
        let enter = |pressed| Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        frame(vec![]);
        frame(tap(40.));
        assert!(frame(vec![Event::Text("pwd".into())]).is_empty());
        assert_eq!(frame(vec![enter(true), enter(false)]), ["pwd\r"]);
        assert!(frame(vec![Event::Text("ls".into())]).is_empty());
        assert_eq!(frame(tap(273.)), ["ls\r"]);
    }

    #[test]
    fn touch_input_submits_once_and_keeps_navigation_separate() {
        let mut term = Terminal::default();
        term.command.push_str("ls -l");
        assert_eq!(term.submit(Key::ArrowUp, Modifiers::NONE), "\x1b[A");
        assert_eq!(term.submit(Key::Enter, Modifiers::NONE), "ls -l\r");
        assert_eq!(term.submit(Key::Enter, Modifiers::NONE), "\r");
        term.command.push_str("café\r\n\x1b");
        assert_eq!(term.submit(Key::Tab, Modifiers::NONE), "café\t");
        term.command.push_str("abandonner");
        assert_eq!(term.submit(Key::C, Modifiers::CTRL), "\x03");
        assert!(term.command.is_empty());
    }
    #[test]
    fn closed_terminal_preserves_output_and_scrollback() {
        let mut term = Terminal::default();
        for i in 0..55 {
            term.feed(format!("line {i}\r\n").as_bytes());
        }
        term.scroll(9);
        assert!(term.transcript().starts_with("line 0\nline 1\n"));
        assert!(term.transcript().ends_with("line 54"));
        assert_eq!(term.transcript().lines().count(), 55);
        assert_eq!(term.parser.screen().scrollback(), 9);
        term.feed(b"last error");
        assert!(term.transcript().ends_with("last error"));
    }

    #[test]
    fn encoded_keys_and_grid() {
        assert_eq!(
            key_sequence(Key::C, Modifiers::CTRL, false).as_deref(),
            Some("\x03")
        );
        assert_eq!(
            key_sequence(Key::ArrowUp, Modifiers::NONE, true).as_deref(),
            Some("\x1bOA")
        );
        let mut t = Terminal::default();
        t.feed(b"\x1b[32mabc\r\n");
        t.feed("été".as_bytes());
        assert_eq!(t.parser.screen().contents(), "abc\nété");
        assert_eq!(
            t.parser.screen().cell(0, 0).unwrap().fgcolor(),
            Color::Idx(2)
        );
        assert_eq!(color(Color::Idx(231), FG, false), Color32::WHITE);
    }
}
