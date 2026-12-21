use super::*;

const DEFAULT: &str = "Ctrl+Alt+L";

pub(super) struct Shortcut {
    path: PathBuf,
    draft: String,
    saved: String,
    error: Option<String>,
    recording: bool,
}

fn canonical_key_name(raw: &str) -> Option<&'static str> {
    let upper = raw.trim().to_ascii_uppercase();
    if upper.len() == 1 && upper.as_bytes()[0].is_ascii_alphanumeric() {
        return None; // Handled dynamically by caller.
    }
    match upper.as_str() {
        "F1" => Some("F1"),
        "F2" => Some("F2"),
        "F3" => Some("F3"),
        "F4" => Some("F4"),
        "F5" => Some("F5"),
        "F6" => Some("F6"),
        "F7" => Some("F7"),
        "F8" => Some("F8"),
        "F9" => Some("F9"),
        "F10" => Some("F10"),
        "F11" => Some("F11"),
        "F12" => Some("F12"),
        "SPACE" => Some("Space"),
        "ENTER" | "RETURN" => Some("Enter"),
        "TAB" => Some("Tab"),
        "BACKSPACE" => Some("Backspace"),
        "DELETE" | "DEL" => Some("Delete"),
        "INSERT" | "INS" => Some("Insert"),
        "HOME" => Some("Home"),
        "END" => Some("End"),
        "PAGEUP" | "PGUP" => Some("PageUp"),
        "PAGEDOWN" | "PGDN" => Some("PageDown"),
        "UP" | "ARROWUP" => Some("Up"),
        "DOWN" | "ARROWDOWN" => Some("Down"),
        "LEFT" | "ARROWLEFT" => Some("Left"),
        "RIGHT" | "ARROWRIGHT" => Some("Right"),
        "MINUS" | "-" => Some("Minus"),
        "EQUALS" | "=" => Some("Equals"),
        "COMMA" | "," => Some("Comma"),
        "PERIOD" | "." => Some("Period"),
        "SLASH" | "/" => Some("Slash"),
        "BACKSLASH" | "\\" => Some("Backslash"),
        "SEMICOLON" | ";" => Some("Semicolon"),
        "QUOTE" | "'" => Some("Quote"),
        "BACKTICK" | "`" => Some("Backtick"),
        "BRACKETLEFT" | "[" => Some("BracketLeft"),
        "BRACKETRIGHT" | "]" => Some("BracketRight"),
        _ => None,
    }
}

fn egui_key_name(key: egui::Key) -> Option<&'static str> {
    use egui::Key::*;
    Some(match key {
        A => "A",
        B => "B",
        C => "C",
        D => "D",
        E => "E",
        F => "F",
        G => "G",
        H => "H",
        I => "I",
        J => "J",
        K => "K",
        L => "L",
        M => "M",
        N => "N",
        O => "O",
        P => "P",
        Q => "Q",
        R => "R",
        S => "S",
        T => "T",
        U => "U",
        V => "V",
        W => "W",
        X => "X",
        Y => "Y",
        Z => "Z",
        Num0 => "0",
        Num1 => "1",
        Num2 => "2",
        Num3 => "3",
        Num4 => "4",
        Num5 => "5",
        Num6 => "6",
        Num7 => "7",
        Num8 => "8",
        Num9 => "9",
        F1 => "F1",
        F2 => "F2",
        F3 => "F3",
        F4 => "F4",
        F5 => "F5",
        F6 => "F6",
        F7 => "F7",
        F8 => "F8",
        F9 => "F9",
        F10 => "F10",
        F11 => "F11",
        F12 => "F12",
        Space => "Space",
        Enter => "Enter",
        Tab => "Tab",
        Backspace => "Backspace",
        Delete => "Delete",
        Insert => "Insert",
        Home => "Home",
        End => "End",
        PageUp => "PageUp",
        PageDown => "PageDown",
        ArrowUp => "Up",
        ArrowDown => "Down",
        ArrowLeft => "Left",
        ArrowRight => "Right",
        Minus => "Minus",
        Equals => "Equals",
        Comma => "Comma",
        Period => "Period",
        Slash => "Slash",
        Backslash => "Backslash",
        Semicolon => "Semicolon",
        Quote => "Quote",
        Backtick => "Backtick",
        OpenBracket => "BracketLeft",
        CloseBracket => "BracketRight",
        _ => return None,
    })
}

pub(super) fn normalize(input: &str) -> Option<String> {
    if input.trim().is_empty() {
        return Some(String::new());
    }
    let mut parts: Vec<String> = input
        .split('+')
        .map(|s| s.trim().to_ascii_uppercase())
        .collect();
    let raw_key = parts.pop()?;
    if raw_key.is_empty() {
        return None;
    }
    let key = if raw_key.len() == 1 && raw_key.as_bytes()[0].is_ascii_alphanumeric() {
        raw_key
    } else {
        canonical_key_name(&raw_key)?.to_owned()
    };
    let is_fn_key =
        key.starts_with('F') && key.len() >= 2 && key[1..].bytes().all(|b| b.is_ascii_digit());
    let mut out = Vec::new();
    for name in ["Ctrl", "Alt", "Shift"] {
        if parts.iter().any(|s| s.eq_ignore_ascii_case(name)) {
            out.push(name.to_owned());
        }
    }
    if out.len() != parts.len() {
        return None;
    }
    let has_ctrl_or_alt = out.iter().any(|s| s == "Ctrl" || s == "Alt");
    if !has_ctrl_or_alt && !(is_fn_key && out.iter().any(|s| s == "Shift")) {
        return None;
    }
    out.push(key);
    Some(out.join("+"))
}

impl Shortcut {
    pub(super) fn load() -> Option<Self> {
        let path = PathBuf::from(std::env::var_os("LCSC_SHORTCUT_PATH")?);
        let saved = std::fs::read_to_string(&path).unwrap_or_else(|_| DEFAULT.into());
        Some(Self {
            path,
            draft: saved.clone(),
            saved,
            error: None,
            recording: false,
        })
    }

    pub(super) fn save(&mut self) -> bool {
        self.recording = false;
        let Some(value) = normalize(&self.draft) else {
            self.error = Some("请用 Ctrl/Alt 组合按键，或 Shift+F1–F12".into());
            return false;
        };
        if value != self.saved {
            let write = || -> std::io::Result<()> {
                let mut tmp = tempfile::NamedTempFile::new_in(self.path.parent().unwrap())?;
                tmp.write_all(value.as_bytes())?;
                tmp.persist(&self.path).map_err(|e| e.error)?;
                Ok(())
            };
            if let Err(e) = write() {
                self.error = Some(format!("快捷键未保存 · {e}"));
                return false;
            }
        }
        self.saved = value.clone();
        self.draft = value;
        self.error = None;
        true
    }

    fn capture_live(&mut self, ui: &mut egui::Ui) {
        if !self.recording {
            return;
        }
        ui.ctx().request_repaint();
        let captured = ui.input(|i| {
            if i.key_pressed(egui::Key::Escape) {
                return Some(Err(()));
            }
            for event in &i.events {
                if let egui::Event::Key {
                    key,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } = event
                {
                    let Some(name) = egui_key_name(*key) else {
                        continue;
                    };
                    let mut parts = Vec::new();
                    if modifiers.ctrl || modifiers.command {
                        parts.push("Ctrl");
                    }
                    if modifiers.alt {
                        parts.push("Alt");
                    }
                    if modifiers.shift {
                        parts.push("Shift");
                    }
                    parts.push(name);
                    return Some(Ok(parts.join("+")));
                }
            }
            None
        });
        match captured {
            Some(Err(())) => {
                self.recording = false;
            }
            Some(Ok(chord)) => {
                if let Some(norm) = normalize(&chord) {
                    self.draft = norm;
                    self.error = None;
                    self.recording = false;
                } else {
                    self.error = Some("请配合 Ctrl / Alt（或 Shift+F1–F12）".into());
                }
            }
            None => {}
        }
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui) {
        let colors = Palette::from(ui.visuals());
        self.capture_live(ui);
        ui.separator();
        ui.horizontal(|ui| {
            ui.label("唤起快捷键");
            let edit = ui.add_enabled(
                !self.recording,
                egui::TextEdit::singleline(&mut self.draft)
                    .desired_width(116.)
                    .char_limit(32)
                    .hint_text(
                        RichText::new(if self.recording {
                            "请按键…"
                        } else {
                            "已禁用"
                        })
                        .color(colors.muted),
                    ),
            );
            if edit.changed() {
                self.error = None;
            }
            let rec_label = if self.recording {
                "取消录制"
            } else {
                "录制"
            };
            if ui.small_button(rec_label).clicked() {
                self.recording = !self.recording;
                self.error = None;
            }
        });
        ui.horizontal(|ui| {
            if ui.small_button("禁用").clicked() {
                self.draft.clear();
                self.recording = false;
                self.error = None;
            }
            if ui.small_button("默认").clicked() {
                self.draft = DEFAULT.into();
                self.recording = false;
                self.error = None;
            }
            if self.recording {
                ui.label(
                    RichText::new("正在监听按键… (Esc 取消)")
                        .size(11.)
                        .color(colors.accent),
                );
            }
        });
        if let Some(error) = &self.error {
            ui.colored_label(colors.error, error);
        } else if !self.recording {
            ui.label(
                RichText::new("支持字母/数字/F1–F12/方向键/Space 等 · 点完成保存")
                    .size(11.)
                    .color(colors.muted),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_rules() {
        assert_eq!(normalize("alt + ctrl + l").as_deref(), Some(DEFAULT));
        assert_eq!(normalize("Ctrl+Shift+F6").as_deref(), Some("Ctrl+Shift+F6"));
        assert_eq!(normalize("Ctrl+Alt+F12").as_deref(), Some("Ctrl+Alt+F12"));
        assert_eq!(normalize("Alt+Space").as_deref(), Some("Alt+Space"));
        assert_eq!(normalize("Shift+F9").as_deref(), Some("Shift+F9"));
        assert_eq!(normalize("").as_deref(), Some(""));
        for text in ["L", "shift+a", "ctrl+ctrl+l", "ctrl++", "ctrl+Esc"] {
            assert_eq!(normalize(text), None, "should reject {text}");
        }
    }
}
