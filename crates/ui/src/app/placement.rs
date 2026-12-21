//! One outstanding request per toolbar window. No KiCad credentials enter the picker.
use super::*;

#[derive(serde::Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(super) enum Reply {
    Ready,
    Cancelled,
    Review { message: String },
    Error { message: String },
}

pub(super) struct Pending {
    id: u64,
    part: CatalogPart,
    rx: Receiver<Reply>,
    review: Option<String>,
    started: std::time::Instant,
}

pub(super) fn emit(msg: serde_json::Value) -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "LCSC11 {msg}")?;
    out.flush()
}

// Only the interactive picker owns the user's foreground input. Delegate to
// this session's host before it tries to activate the verified editor HWND.
#[cfg(windows)]
pub(super) fn grant_host_focus() -> Option<bool> {
    #[link(name = "user32")]
    extern "system" {
        fn AllowSetForegroundWindow(process_id: u32) -> i32;
    }
    let pid = std::env::var("LCSC_RESIDENT_PIPE")
        .ok()?
        .parse::<u32>()
        .ok()?;
    if matches!(pid, 0 | 1 | u32::MAX) {
        return None;
    }
    // SAFETY: the Win32 function takes a process ID by value, with no pointers.
    Some(unsafe { AllowSetForegroundWindow(pid) != 0 })
}

#[cfg(not(windows))]
pub(super) fn grant_host_focus() -> Option<bool> {
    None
}

impl PickerApp {
    pub(super) fn begin_placement(&mut self, ctx: &egui::Context, part: CatalogPart) {
        if self.pending.is_some() {
            return;
        }
        if !self.kicad.as_ref().is_some_and(|target| target.cursor) {
            self.place_dialog = Some(part);
            return;
        }
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let started = std::time::Instant::now();
        if let Err(e) = emit(serde_json::json!({"action":"prepare","id":id,"part":part})) {
            self.info_dialog = Some(("无法发送放置请求".into(), e.to_string()));
            return;
        }
        let (tx, rx) = mpsc::channel();
        let context = ctx.clone();
        thread::spawn(move || loop {
            let mut line = String::new();
            if !matches!(std::io::stdin().read_line(&mut line),Ok(n) if n>0) {
                break;
            }
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
                break;
            };
            if value.get("id").is_some_and(|v| v.as_u64() != Some(id)) {
                break;
            }
            let Ok(reply) = serde_json::from_value::<Reply>(value) else {
                break;
            };
            let review = matches!(reply, Reply::Review { .. });
            if tx.send(reply).is_err() {
                break;
            }
            context.request_repaint();
            if !review {
                return;
            }
        });
        self.pending = Some(Pending {
            id,
            part,
            rx,
            review: None,
            started,
        });
        ctx.request_repaint();
    }

    pub(super) fn poll_placement(&mut self, ctx: &egui::Context) {
        let Some(mut p) = self.pending.take() else {
            return;
        };
        if ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        match p.rx.try_recv() {
            Ok(Reply::Cancelled) => return,
            Ok(Reply::Ready) => {
                self.confirm_part(p.part.lcsc.clone(), p.part.mpn.clone());
                let focus_granted = grant_host_focus();
                if let Err(e) = emit(serde_json::json!({"action":"commit","id":p.id,
                    "focus_granted":focus_granted,
                    "lcsc":p.part.lcsc,"ui_us":p.started.elapsed().as_micros()}))
                {
                    self.info_dialog = Some(("无法返回编辑器".into(), e.to_string()));
                } else if std::env::var_os("LCSC_RESIDENT_PIPE").is_none() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                } else {
                    self.picker_focused = false;
                }
                return;
            }
            Ok(Reply::Error { message }) => {
                self.info_dialog = Some((format!("{} 未放置", p.part.lcsc), message));
                return;
            }
            Ok(Reply::Review { message }) => p.review = Some(message),
            Err(mpsc::TryRecvError::Disconnected) => {
                self.info_dialog = Some((
                    "宿主连接已断开".into(),
                    "请从 KiCad 工具栏重新打开选择器。".into(),
                ));
                return;
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
        if let Some(message) = &p.review {
            let mut decision = None;
            egui::Window::new(format!("{} · 原生匹配待确认", p.part.lcsc))
                .anchor(Align2::CENTER_CENTER, [0., 0.])
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.set_width(440.);
                    ui.label(message);
                    ui.horizontal(|ui| {
                        if ui.button("取消并返回").clicked()
                            || ui.input(|i| i.key_pressed(egui::Key::Escape))
                        {
                            decision = Some(false);
                        }
                        if ui.button("放弃待确认候选并转换").clicked() {
                            decision = Some(true);
                        }
                    });
                });
            if let Some(approve) = decision {
                if emit(serde_json::json!({"id":p.id,"action":if approve{"approve"}else{"cancel"}}))
                    .is_err()
                {
                    self.status_message = "宿主连接已断开".into();
                    return;
                }
                p.review = None;
            }
        } else if p.started.elapsed() >= Duration::from_millis(160) {
            egui::Window::new("准备元件")
                .anchor(Align2::CENTER_CENTER, [0., 0.])
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(format!("正在准备 {}…", p.part.lcsc));
                    });
                    ui.label("关闭选择器可取消放置");
                });
        } else {
            ctx.request_repaint_after(Duration::from_millis(160));
        }
        self.pending = Some(p);
    }
}
use std::time::Duration;
