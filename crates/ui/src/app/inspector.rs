use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use chrono::Utc;
use eframe::egui::{
    self, Align, Align2, Color32, FontId, Layout, Pos2, Rect, RichText, Sense, Stroke, Vec2,
};
use lcsc_assets_convert::{
    parse_footprint_document, parse_symbol_document, GraphicSegment, SymbolArc, SymbolCircle,
    SymbolDocument, SymbolPolyline,
};
use lcsc_catalog::CacheDb;
use lcsc_domain::{
    normalize_pad_number, AssetKind, CatalogPart, FootprintGeometry, PadShape, SymbolGeometry,
};
use lcsc_kicad_index::library_from_texts;
use serde_json::Value;

use super::widgets::{draw_library_badge, extract_key_specs, primary, smt_process_hint};
use super::Palette;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PreviewSource {
    Compare,
    Native,
    Target,
}

#[derive(Debug, Clone)]
pub(super) struct CandidateInfo {
    pub library: String,
    pub asset_name: String,
    pub source_path: Option<String>,
    pub score: f64,
    pub confidence: String,
    pub has_conflicts: bool,
    pub pin_swapped: bool,
}

impl CandidateInfo {
    pub fn reference(&self) -> String {
        format!("{}:{}", self.library, self.asset_name)
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct DiffSummary {
    pub keys: BTreeSet<String>,
    pub summary: String,
    pub has_diff: bool,
}

#[derive(Debug, Clone)]
pub(super) struct SymbolGraphics {
    pub geometry: SymbolGeometry,
    pub body_rects: Vec<((f64, f64), (f64, f64))>,
    pub body_polylines: Vec<SymbolPolyline>,
    pub body_circles: Vec<SymbolCircle>,
    pub body_arcs: Vec<SymbolArc>,
    pub is_native: bool,
}

impl SymbolGraphics {
    fn from_easyeda(doc: SymbolDocument) -> Self {
        Self {
            geometry: doc.geometry,
            body_rects: doc.body_rects,
            body_polylines: doc.body_polylines,
            body_circles: doc.body_circles,
            body_arcs: doc.body_arcs,
            is_native: false,
        }
    }

    fn from_native(geometry: SymbolGeometry) -> Self {
        Self {
            geometry,
            body_rects: Vec::new(),
            body_polylines: Vec::new(),
            body_circles: Vec::new(),
            body_arcs: Vec::new(),
            is_native: true,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct AssetPreview {
    pub status: String,
    pub reference: Option<String>,
    pub note: String,
    pub native_sym: Option<SymbolGraphics>,
    pub target_sym: Option<SymbolGraphics>,
    pub native_fp: Option<FootprintGeometry>,
    pub target_fp: Option<FootprintGeometry>,
    pub target_fp_segments: Vec<GraphicSegment>,
    pub candidates: Vec<CandidateInfo>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct InspectorData {
    pub lcsc: String,
    pub has_resolution: bool,
    pub symbol: AssetPreview,
    pub footprint: AssetPreview,
    pub saved_fp_pref: Option<String>,
}

enum InspectorRequest {
    Load {
        data_dir: PathBuf,
        lcsc: String,
        package: String,
    },
    Rebind {
        data_dir: PathBuf,
        lcsc: String,
        package: String,
        kind: AssetKind,
        library: String,
        asset_name: String,
        remember_pref: bool,
    },
    LoadCandidate {
        lcsc: String,
        kind: AssetKind,
        library: String,
        asset_name: String,
        source_path: String,
    },
    Shutdown,
}

enum InspectorMessage {
    Loaded(InspectorData),
    CandidateLoaded {
        lcsc: String,
        kind: AssetKind,
        reference: String,
        sym: Option<SymbolGraphics>,
        fp: Option<FootprintGeometry>,
    },
    Rebound {
        lcsc: String,
        kind: AssetKind,
        reference: String,
        pref_saved: bool,
        error: Option<String>,
    },
}

pub(super) struct InspectorController {
    tx: Sender<InspectorRequest>,
    rx: Receiver<InspectorMessage>,
    active_code: Option<String>,
    data_dir: Option<PathBuf>,
    loading: bool,
    data: Option<InspectorData>,
    symbol_source: PreviewSource,
    footprint_source: PreviewSource,
    remember_fp_pref: bool,
    feedback: Option<(String, bool)>,
    pub open: bool,
}

impl InspectorController {
    pub fn new(ctx: &egui::Context) -> Self {
        let (tx, req_rx) = mpsc::channel();
        let (res_tx, rx) = mpsc::channel();
        let worker_ctx = ctx.clone();
        let _ = thread::Builder::new()
            .name("lcsc-picker-inspector".to_owned())
            .spawn(move || inspector_worker(req_rx, res_tx, worker_ctx));
        Self {
            tx,
            rx,
            active_code: None,
            data_dir: None,
            loading: false,
            data: None,
            symbol_source: PreviewSource::Compare,
            footprint_source: PreviewSource::Compare,
            remember_fp_pref: true,
            feedback: None,
            open: true,
        }
    }

    pub fn poll(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                InspectorMessage::Loaded(incoming) => {
                    if self.active_code.as_deref() == Some(incoming.lcsc.as_str()) {
                        self.symbol_source =
                            default_source(incoming.symbol.native_sym.is_some(), incoming.symbol.target_sym.is_some());
                        self.footprint_source = default_source(
                            incoming.footprint.native_fp.is_some(),
                            incoming.footprint.target_fp.is_some(),
                        );
                        self.data = Some(incoming);
                        self.loading = false;
                    }
                }
                InspectorMessage::CandidateLoaded {
                    lcsc,
                    kind,
                    reference,
                    sym,
                    fp,
                } => {
                    if self.active_code.as_deref() == Some(lcsc.as_str()) {
                        if let Some(data) = &mut self.data {
                            match kind {
                                AssetKind::Symbol => {
                                    data.symbol.reference = Some(reference);
                                    data.symbol.native_sym = sym;
                                }
                                AssetKind::Footprint => {
                                    data.footprint.reference = Some(reference);
                                    data.footprint.native_fp = fp;
                                }
                                _ => {}
                            }
                        }
                    }
                }
                InspectorMessage::Rebound {
                    lcsc,
                    kind,
                    reference,
                    pref_saved,
                    error,
                } => {
                    if self.active_code.as_deref() == Some(lcsc.as_str()) {
                        if let Some(err) = error {
                            self.feedback = Some((format!("改绑失败：{err}"), true));
                        } else {
                            if let Some(data) = &mut self.data {
                                match kind {
                                    AssetKind::Symbol => {
                                        data.symbol.status = "user_bound".to_owned();
                                        data.symbol.reference = Some(reference.clone());
                                    }
                                    AssetKind::Footprint => {
                                        data.footprint.status = "user_bound".to_owned();
                                        data.footprint.reference = Some(reference.clone());
                                        if pref_saved {
                                            data.saved_fp_pref = Some(reference.clone());
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            let suffix = if pref_saved { "（已记住封装偏好）" } else { "" };
                            self.feedback = Some((format!("已绑定 {reference}{suffix}"), false));
                        }
                    }
                }
            }
        }
    }

    pub fn select(&mut self, data_dir: PathBuf, part: &CatalogPart) {
        if self.active_code.as_deref() == Some(part.lcsc.as_str()) {
            return;
        }
        self.active_code = Some(part.lcsc.clone());
        self.data_dir = Some(data_dir.clone());
        self.loading = true;
        self.data = None;
        self.feedback = None;
        self.open = true;
        let _ = self.tx.send(InspectorRequest::Load {
            data_dir,
            lcsc: part.lcsc.clone(),
            package: part.package.clone(),
        });
    }

    pub fn show_panel(&mut self, ctx: &egui::Context, part: &CatalogPart, ready: bool) -> bool {
        let colors = Palette::from(&ctx.style().visuals);
        if !self.open {
            return false;
        }
        let mut trigger_place = false;
        let mut close = false;
        egui::SidePanel::right("geometry_inspector")
            .resizable(true)
            .default_width(356.0)
            .width_range(260.0..=540.0)
            .frame(
                egui::Frame::NONE
                    .fill(colors.surface)
                    .stroke(Stroke::new(1.0, colors.divider))
                    .inner_margin(egui::Margin::same(10)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("元件对比预览")
                            .size(13.0)
                            .strong()
                            .color(colors.text),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("×").size(15.0).color(colors.muted),
                                )
                                .frame(false)
                                .min_size(Vec2::new(20.0, 20.0)),
                            )
                            .on_hover_text("收起预览侧栏")
                            .clicked()
                        {
                            close = true;
                        }
                    });
                });
                ui.separator();

                egui::ScrollArea::vertical()
                    .id_salt("inspector_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let title = if part.mpn.trim().is_empty() {
                            &part.lcsc
                        } else {
                            &part.mpn
                        };
                        ui.label(RichText::new(title).size(14.0).strong().color(colors.text));
                        let (economy_hint, mount_hint) = smt_process_hint(part);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(6.0, 3.0);
                            ui.label(RichText::new(&part.lcsc).size(11.5).color(colors.accent));
                            ui.label(RichText::new(&part.package).size(11.5).color(colors.muted));
                            draw_library_badge(ui, part.library_type, 10.5);
                            ui.label(
                                RichText::new(format!("{economy_hint} · {mount_hint}"))
                                    .size(10.5)
                                    .color(colors.muted),
                            );
                        });
                        if !part.manufacturer.trim().is_empty() {
                            ui.label(
                                RichText::new(&part.manufacturer)
                                    .size(11.5)
                                    .color(colors.muted),
                            );
                        }
                        if !part.description.trim().is_empty() {
                            ui.label(
                                RichText::new(&part.description)
                                    .size(11.0)
                                    .color(colors.muted),
                            );
                        }
                        let specs = extract_key_specs(&part.description);
                        if !specs.is_empty() {
                            ui.add_space(2.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                                for spec in specs {
                                    egui::Frame::NONE
                                        .fill(colors.inset)
                                        .stroke(Stroke::new(1.0, colors.divider))
                                        .corner_radius(3)
                                        .inner_margin(egui::Margin::symmetric(5, 1))
                                        .show(ui, |ui| {
                                            ui.label(
                                                RichText::new(spec).size(10.5).color(colors.text),
                                            );
                                        });
                                }
                            });
                        }

                        ui.add_space(6.0);
                        if ui
                            .add_enabled(
                                ready,
                                primary(colors, "选用此元件")
                                    .min_size(Vec2::new(ui.available_width(), 28.0)),
                            )
                            .clicked()
                        {
                            trigger_place = true;
                        }
                        if let Some((msg, is_err)) = &self.feedback {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(msg)
                                    .size(11.0)
                                    .color(if *is_err { colors.error } else { colors.success }),
                            );
                        }
                        ui.add_space(6.0);
                        ui.separator();

                        if self.loading {
                            ui.add_space(10.0);
                            ui.label(
                                RichText::new("正在读取本地符号与封装几何…")
                                    .size(11.5)
                                    .color(colors.muted),
                            );
                            return;
                        }

                        let Some(data) = &self.data else {
                            ui.add_space(10.0);
                            ui.label(
                                RichText::new(
                                    "暂无本地几何预览。选用或运行匹配后可查看真实引脚与焊盘。",
                                )
                                .size(11.5)
                                .color(colors.muted),
                            );
                            return;
                        };

                        let sym_diff = match (&data.symbol.native_sym, &data.symbol.target_sym) {
                            (Some(n), Some(t)) => compute_symbol_diff(&n.geometry, &t.geometry),
                            _ => DiffSummary::default(),
                        };
                        let fp_diff = match (&data.footprint.native_fp, &data.footprint.target_fp) {
                            (Some(n), Some(t)) => compute_footprint_diff(n, t),
                            _ => DiffSummary::default(),
                        };

                        let mut pending_actions = Vec::new();
                        // Symbol section
                        ui.add_space(4.0);
                        show_section_header(
                            ui,
                            "符号预览",
                            &data.symbol,
                            &mut self.symbol_source,
                            data.symbol.native_sym.is_some(),
                            data.symbol.target_sym.is_some(),
                        );
                        show_diff_line(ui, &sym_diff, colors);
                        render_symbol_area(
                            ui,
                            self.symbol_source,
                            data.symbol.native_sym.as_ref(),
                            data.symbol.target_sym.as_ref(),
                            &sym_diff.keys,
                        );
                        if let Some(action) =
                            show_candidate_bar(ui, AssetKind::Symbol, &data.symbol, false, &mut self.remember_fp_pref, colors)
                        {
                            pending_actions.push(action);
                        }

                        ui.add_space(10.0);
                        // Footprint section
                        show_section_header(
                            ui,
                            "封装预览",
                            &data.footprint,
                            &mut self.footprint_source,
                            data.footprint.native_fp.is_some(),
                            data.footprint.target_fp.is_some(),
                        );
                        if let Some(pref) = &data.saved_fp_pref {
                            ui.label(
                                RichText::new(format!("已记住偏好：{pref}"))
                                    .size(10.5)
                                    .color(colors.accent),
                            );
                        }
                        show_diff_line(ui, &fp_diff, colors);
                        render_footprint_area(
                            ui,
                            self.footprint_source,
                            data.footprint.native_fp.as_ref(),
                            data.footprint.target_fp.as_ref(),
                            &data.footprint.target_fp_segments,
                            &fp_diff.keys,
                        );
                        if let Some(action) = show_candidate_bar(
                            ui,
                            AssetKind::Footprint,
                            &data.footprint,
                            true,
                            &mut self.remember_fp_pref,
                            colors,
                        ) {
                            pending_actions.push(action);
                        }

                        if !data.has_resolution {
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(
                                    "尚未执行本地匹配；如缓存存在 EasyEDA 文档则仅显示目标预览。",
                                )
                                .size(10.5)
                                .color(colors.muted),
                            );
                        }
                        for action in pending_actions {
                            self.dispatch_candidate_action(part, action);
                        }
                    });
            });
        if close {
            self.open = false;
        }
        trigger_place
    }

    fn dispatch_candidate_action(&mut self, part: &CatalogPart, action: CandidateAction) {
        let Some(data_dir) = self.data_dir.clone() else {
            return;
        };
        match action {
            CandidateAction::Preview(kind, cand) => {
                if let Some(path) = cand.source_path {
                    let _ = self.tx.send(InspectorRequest::LoadCandidate {
                        lcsc: part.lcsc.clone(),
                        kind,
                        library: cand.library,
                        asset_name: cand.asset_name,
                        source_path: path,
                    });
                }
            }
            CandidateAction::Bind(kind, cand, remember) => {
                let _ = self.tx.send(InspectorRequest::Rebind {
                    data_dir,
                    lcsc: part.lcsc.clone(),
                    package: part.package.clone(),
                    kind,
                    library: cand.library,
                    asset_name: cand.asset_name,
                    remember_pref: remember && kind == AssetKind::Footprint,
                });
            }
        }
    }
    /// Compact inline vector preview for the confirmation popup (`place_dialog`).
    pub fn show_compact_preview(&self, ui: &mut egui::Ui, lcsc: &str) {
        let Some(data) = self.data.as_ref().filter(|d| d.lcsc == lcsc) else {
            return;
        };
        let has_any = data.symbol.native_sym.is_some()
            || data.symbol.target_sym.is_some()
            || data.footprint.native_fp.is_some()
            || data.footprint.target_fp.is_some();
        if !has_any {
            return;
        }
        let colors = Palette::from(ui.visuals());
        let sym_diff = match (&data.symbol.native_sym, &data.symbol.target_sym) {
            (Some(n), Some(t)) => compute_symbol_diff(&n.geometry, &t.geometry),
            _ => DiffSummary::default(),
        };
        let fp_diff = match (&data.footprint.native_fp, &data.footprint.target_fp) {
            (Some(n), Some(t)) => compute_footprint_diff(n, t),
            _ => DiffSummary::default(),
        };
        let has_swap = data
            .symbol
            .candidates
            .iter()
            .chain(data.footprint.candidates.iter())
            .any(|c| c.pin_swapped);
        if has_swap {
            ui.colored_label(
                colors.warning,
                "极性/引脚提示：候选与 EasyEDA 目标存在 pin_swapped，请核对 1 脚与极性。",
            );
        }
        let w = ((ui.available_width() - 6.0) * 0.5).max(120.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let r1 = ui.allocate_exact_size(Vec2::new(w, 108.0), Sense::hover()).0;
            draw_symbol_canvas(
                ui,
                r1,
                data.symbol.native_sym.as_ref().or(data.symbol.target_sym.as_ref()),
                &sym_diff.keys,
            );
            let r2 = ui.allocate_exact_size(Vec2::new(w, 108.0), Sense::hover()).0;
            let fp = data
                .footprint
                .native_fp
                .as_ref()
                .or(data.footprint.target_fp.as_ref());
            let segs = if data.footprint.native_fp.is_none() {
                data.footprint.target_fp_segments.as_slice()
            } else {
                &[]
            };
            draw_footprint_canvas(ui, r2, fp, segs, "封装", &fp_diff.keys);
        });
        show_diff_line(ui, &sym_diff, colors);
        show_diff_line(ui, &fp_diff, colors);
    }
}

impl Drop for InspectorController {
    fn drop(&mut self) {
        let _ = self.tx.send(InspectorRequest::Shutdown);
    }
}

enum CandidateAction {
    Preview(AssetKind, CandidateInfo),
    Bind(AssetKind, CandidateInfo, bool),
}

fn default_source(has_native: bool, has_target: bool) -> PreviewSource {
    if has_native && has_target {
        PreviewSource::Compare
    } else if has_native {
        PreviewSource::Native
    } else {
        PreviewSource::Target
    }
}

fn show_diff_line(ui: &mut egui::Ui, diff: &DiffSummary, colors: Palette) {
    if diff.summary.is_empty() {
        return;
    }
    let color = if diff.has_diff {
        colors.warning
    } else {
        colors.success
    };
    ui.add(
        egui::Label::new(RichText::new(&diff.summary).size(10.5).color(color)).truncate(),
    )
    .on_hover_text(&diff.summary);
}

fn show_candidate_bar(
    ui: &mut egui::Ui,
    kind: AssetKind,
    preview: &AssetPreview,
    allow_remember: bool,
    remember_pref: &mut bool,
    colors: Palette,
) -> Option<CandidateAction> {
    if preview.candidates.is_empty() {
        return None;
    }
    let mut action = None;
    ui.add_space(2.0);
    if allow_remember {
        ui.checkbox(remember_pref, RichText::new("记住此类封装偏好").size(10.5));
    }
    for cand in preview.candidates.iter().take(4) {
        let reference = cand.reference();
        let is_active = preview.reference.as_deref() == Some(reference.as_str());
        let conf_tag = match cand.confidence.to_ascii_lowercase().as_str() {
            "high" => "高",
            "medium" => "中",
            "low" => "低",
            _ => "",
        };
        let swap_tag = if cand.pin_swapped { " · 极性调换" } else { "" };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let label = if conf_tag.is_empty() {
                format!("{reference}  ({:.2}){swap_tag}", cand.score)
            } else {
                format!("{reference}  ({:.2}·{conf_tag}){swap_tag}", cand.score)
            };
            let text_color = if cand.has_conflicts {
                colors.error
            } else if cand.pin_swapped {
                colors.warning
            } else if is_active {
                colors.accent
            } else {
                colors.text
            };
            if ui
                .add(
                    egui::SelectableLabel::new(
                        is_active,
                        RichText::new(&label).size(10.5).color(text_color),
                    ),
                )
                .on_hover_text("点击预览此原生候选")
                .clicked()
            {
                action = Some(CandidateAction::Preview(kind, cand.clone()));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .small_button(if is_active && preview.status == "user_bound" {
                        "已绑定"
                    } else {
                        "绑定"
                    })
                    .clicked()
                {
                    action = Some(CandidateAction::Bind(kind, cand.clone(), *remember_pref));
                }
            });
        });
    }
    action
}

fn render_symbol_area(
    ui: &mut egui::Ui,
    source: PreviewSource,
    native: Option<&SymbolGraphics>,
    target: Option<&SymbolGraphics>,
    diff_pins: &BTreeSet<String>,
) {
    match (source, native, target) {
        (PreviewSource::Compare, Some(n), Some(t)) => {
            let w = ((ui.available_width() - 6.0) * 0.5).max(80.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let r1 = ui.allocate_exact_size(Vec2::new(w, 138.0), Sense::hover()).0;
                draw_symbol_canvas(ui, r1, Some(n), diff_pins);
                let r2 = ui.allocate_exact_size(Vec2::new(w, 138.0), Sense::hover()).0;
                draw_symbol_canvas(ui, r2, Some(t), diff_pins);
            });
        }
        (PreviewSource::Target, _, _) => {
            let r = ui
                .allocate_exact_size(Vec2::new(ui.available_width(), 150.0), Sense::hover())
                .0;
            draw_symbol_canvas(ui, r, target.or(native), diff_pins);
        }
        _ => {
            let r = ui
                .allocate_exact_size(Vec2::new(ui.available_width(), 150.0), Sense::hover())
                .0;
            draw_symbol_canvas(ui, r, native.or(target), diff_pins);
        }
    }
}

fn render_footprint_area(
    ui: &mut egui::Ui,
    source: PreviewSource,
    native: Option<&FootprintGeometry>,
    target: Option<&FootprintGeometry>,
    target_segments: &[GraphicSegment],
    diff_pads: &BTreeSet<String>,
) {
    match (source, native, target) {
        (PreviewSource::Compare, Some(n), Some(t)) => {
            let w = ((ui.available_width() - 6.0) * 0.5).max(80.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let r1 = ui.allocate_exact_size(Vec2::new(w, 138.0), Sense::hover()).0;
                draw_footprint_canvas(ui, r1, Some(n), &[], "KiCad 原生", diff_pads);
                let r2 = ui.allocate_exact_size(Vec2::new(w, 138.0), Sense::hover()).0;
                draw_footprint_canvas(ui, r2, Some(t), target_segments, "EasyEDA 目标", diff_pads);
            });
        }
        (PreviewSource::Target, _, _) => {
            let r = ui
                .allocate_exact_size(Vec2::new(ui.available_width(), 150.0), Sense::hover())
                .0;
            draw_footprint_canvas(ui, r, target.or(native), target_segments, "EasyEDA 目标", diff_pads);
        }
        _ => {
            let r = ui
                .allocate_exact_size(Vec2::new(ui.available_width(), 150.0), Sense::hover())
                .0;
            draw_footprint_canvas(ui, r, native.or(target), &[], "KiCad 原生", diff_pads);
        }
    }
}

pub(super) fn compute_symbol_diff(native: &SymbolGeometry, target: &SymbolGeometry) -> DiffSummary {
    let mut keys = BTreeSet::new();
    let mut notes = Vec::new();
    let n_map: BTreeMap<String, String> = native
        .pins
        .iter()
        .map(|p| (normalize_pad_number(&p.number), p.name.trim().to_ascii_uppercase()))
        .collect();
    let t_map: BTreeMap<String, String> = target
        .pins
        .iter()
        .map(|p| (normalize_pad_number(&p.number), p.name.trim().to_ascii_uppercase()))
        .collect();
    for num in n_map.keys().chain(t_map.keys()).collect::<BTreeSet<_>>() {
        match (n_map.get(num), t_map.get(num)) {
            (Some(nn), Some(tn)) => {
                fn norm_pin(s: &str) -> &str {
                    match s {
                        "C" | "CATHODE" | "KATHODE" => "K",
                        "ANODE" => "A",
                        "~" | "" => "",
                        _ => s,
                    }
                }
                let a = norm_pin(nn.as_str());
                let b = norm_pin(tn.as_str());
                if !a.is_empty() && !b.is_empty() && a != b && a != num && b != num {
                    keys.insert(num.clone());
                    if notes.len() < 3 {
                        notes.push(format!("{num}({nn}≠{tn})"));
                    }
                }
            }
            (Some(_), None) => {
                keys.insert(num.clone());
                if notes.len() < 3 {
                    notes.push(format!("目标缺{num}"));
                }
            }
            (None, Some(_)) => {
                keys.insert(num.clone());
                if notes.len() < 3 {
                    notes.push(format!("原生缺{num}"));
                }
            }
            (None, None) => {}
        }
    }
    let has_diff = !keys.is_empty();
    let summary = if has_diff {
        format!("{} 处引脚差异：{}", keys.len(), notes.join("、"))
    } else {
        format!("引脚一致（{} 脚）", native.pins.len())
    };
    DiffSummary {
        keys,
        summary,
        has_diff,
    }
}

pub(super) fn compute_footprint_diff(
    native: &FootprintGeometry,
    target: &FootprintGeometry,
) -> DiffSummary {
    let mut keys = BTreeSet::new();
    let mut notes = Vec::new();
    let n_map: BTreeMap<String, bool> = native
        .pads
        .iter()
        .map(|p| (normalize_pad_number(&p.number), p.is_through_hole()))
        .collect();
    let t_map: BTreeMap<String, bool> = target
        .pads
        .iter()
        .map(|p| (normalize_pad_number(&p.number), p.is_through_hole()))
        .collect();
    for num in n_map.keys().chain(t_map.keys()).collect::<BTreeSet<_>>() {
        match (n_map.get(num), t_map.get(num)) {
            (Some(nth), Some(tth)) if nth != tth => {
                keys.insert(num.clone());
                if notes.len() < 3 {
                    notes.push(format!("{num}(SMD≠TH)"));
                }
            }
            (Some(_), None) => {
                keys.insert(num.clone());
                if notes.len() < 3 {
                    notes.push(format!("目标缺{num}"));
                }
            }
            (None, Some(_)) => {
                keys.insert(num.clone());
                if notes.len() < 3 {
                    notes.push(format!("原生缺{num}"));
                }
            }
            _ => {}
        }
    }
    let has_diff = !keys.is_empty();
    let summary = if has_diff {
        format!("{} 处焊盘差异：{}", keys.len(), notes.join("、"))
    } else {
        format!("焊盘编号/类型一致（{} 焊盘）", native.pads.len())
    };
    DiffSummary {
        keys,
        summary,
        has_diff,
    }
}

fn status_badge_style(colors: Palette, status: &str) -> (&'static str, Color32, Color32) {
    match status {
        "kicad_matched" => ("已匹配原生", colors.success, colors.success_bg),
        "user_bound" => ("人工绑定", colors.accent, colors.selected),
        "pending_user" => ("需确认", colors.warning, colors.warning_bg),
        "jlc_fallback" => ("回滚转换", colors.error, colors.error_bg),
        _ => ("待匹配", colors.muted, colors.inset),
    }
}

fn show_section_header(
    ui: &mut egui::Ui,
    title: &str,
    preview: &AssetPreview,
    source: &mut PreviewSource,
    has_native: bool,
    has_target: bool,
) {
    let colors = Palette::from(ui.visuals());
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).size(12.0).strong().color(colors.text));
        let (label, fg, bg) = status_badge_style(colors, &preview.status);
        egui::Frame::NONE
            .fill(bg)
            .corner_radius(3)
            .inner_margin(egui::Margin::symmetric(5, 1))
            .show(ui, |ui| {
                ui.label(RichText::new(label).size(10.0).color(fg));
            });
        if has_native && has_target {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                ui.selectable_value(
                    source,
                    PreviewSource::Target,
                    RichText::new("目标").size(10.0),
                );
                ui.selectable_value(
                    source,
                    PreviewSource::Native,
                    RichText::new("原生").size(10.0),
                );
                ui.selectable_value(
                    source,
                    PreviewSource::Compare,
                    RichText::new("并排").size(10.0),
                );
            });
        }
    });
    if let Some(reference) = &preview.reference {
        ui.add(
            egui::Label::new(RichText::new(reference).size(11.0).color(colors.accent))
                .truncate()
                .selectable(true),
        )
        .on_hover_text(reference);
    } else if !preview.note.is_empty() {
        ui.add(
            egui::Label::new(RichText::new(&preview.note).size(10.5).color(colors.muted))
                .truncate(),
        )
        .on_hover_text(&preview.note);
    }
}

fn draw_symbol_canvas(
    ui: &egui::Ui,
    rect: Rect,
    symbol: Option<&SymbolGraphics>,
    diff_pins: &BTreeSet<String>,
) {
    let colors = Palette::from(ui.visuals());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 6, colors.symbol_canvas);
    painter.rect_stroke(
        rect,
        6,
        Stroke::new(1.0, colors.outline),
        egui::StrokeKind::Inside,
    );
    let Some(sym) = symbol else {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "暂无符号几何",
            FontId::proportional(11.0),
            colors.muted,
        );
        return;
    };

    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut extend = |x: f64, y: f64| {
        if x.is_finite() && y.is_finite() {
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
        }
    };
    for ((x1, y1), (x2, y2)) in &sym.body_rects {
        extend(*x1, *y1);
        extend(*x2, *y2);
    }
    for poly in &sym.body_polylines {
        for &(x, y) in &poly.points_mm {
            extend(x, y);
        }
    }
    for c in &sym.body_circles {
        extend(c.center_mm.0 - c.radius_mm, c.center_mm.1 - c.radius_mm);
        extend(c.center_mm.0 + c.radius_mm, c.center_mm.1 + c.radius_mm);
    }
    for a in &sym.body_arcs {
        extend(a.start_mm.0, a.start_mm.1);
        extend(a.mid_mm.0, a.mid_mm.1);
        extend(a.end_mm.0, a.end_mm.1);
    }
    for pin in &sym.geometry.pins {
        extend(pin.x_mm, pin.y_mm);
        let rad = pin.rotation_deg.to_radians();
        let len = pin.length_mm.max(1.27);
        extend(pin.x_mm + len * rad.cos(), pin.y_mm + len * rad.sin());
    }
    if !min_x.is_finite() {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "无有效引脚",
            FontId::proportional(11.0),
            colors.muted,
        );
        return;
    }

    let inner = rect.shrink(16.0);
    let span_x = (max_x - min_x).max(2.54);
    let span_y = (max_y - min_y).max(2.54);
    let scale = (inner.width() as f64 / span_x).min(inner.height() as f64 / span_y) as f32;
    let cx = (min_x + max_x) * 0.5;
    let cy = (min_y + max_y) * 0.5;
    let to_screen = |x: f64, y: f64| -> Pos2 {
        Pos2::new(
            inner.center().x + ((x - cx) as f32) * scale,
            inner.center().y - ((y - cy) as f32) * scale,
        )
    };

    let pen = colors.symbol_ink;
    let fill_bg = colors.symbol_body;
    let stroke = Stroke::new(1.4, pen);

    for ((x1, y1), (x2, y2)) in &sym.body_rects {
        let a = to_screen(*x1, *y2);
        let b = to_screen(*x2, *y1);
        let r = Rect::from_two_pos(a, b);
        painter.rect_filled(r, 0, fill_bg);
        painter.rect_stroke(r, 0, stroke, egui::StrokeKind::Middle);
    }
    for poly in &sym.body_polylines {
        let pts: Vec<Pos2> = poly
            .points_mm
            .iter()
            .map(|&(x, y)| to_screen(x, y))
            .collect();
        if pts.len() >= 2 {
            if poly.filled && pts.len() >= 3 {
                painter.add(egui::Shape::convex_polygon(pts.clone(), pen, stroke));
            } else {
                painter.add(egui::Shape::line(pts, stroke));
            }
        }
    }
    for c in &sym.body_circles {
        painter.circle_stroke(
            to_screen(c.center_mm.0, c.center_mm.1),
            (c.radius_mm as f32 * scale).max(1.0),
            stroke,
        );
    }
    for a in &sym.body_arcs {
        let pts = vec![
            to_screen(a.start_mm.0, a.start_mm.1),
            to_screen(a.mid_mm.0, a.mid_mm.1),
            to_screen(a.end_mm.0, a.end_mm.1),
        ];
        painter.add(egui::Shape::line(pts, stroke));
    }

    if sym.is_native
        && sym.body_rects.is_empty()
        && sym.body_polylines.is_empty()
        && sym.geometry.pins.len() >= 2
    {
        let mut bx0 = f64::INFINITY;
        let mut bx1 = f64::NEG_INFINITY;
        let mut by0 = f64::INFINITY;
        let mut by1 = f64::NEG_INFINITY;
        for pin in &sym.geometry.pins {
            let rad = pin.rotation_deg.to_radians();
            let ex = pin.x_mm + pin.length_mm * rad.cos();
            let ey = pin.y_mm + pin.length_mm * rad.sin();
            bx0 = bx0.min(ex);
            bx1 = bx1.max(ex);
            by0 = by0.min(ey);
            by1 = by1.max(ey);
        }
        let body = Rect::from_two_pos(to_screen(bx0, by1), to_screen(bx1, by0));
        if body.width() >= 4.0 && body.height() >= 4.0 {
            painter.rect_filled(body, 0, fill_bg);
            painter.rect_stroke(body, 0, stroke, egui::StrokeKind::Middle);
        }
    }

    let show_labels = sym.geometry.pins.len() <= 16;
    let last_pin_num = sym.geometry.pins.last().map(|p| p.number.as_str());
    let warn = colors.warning;
    for pin in &sym.geometry.pins {
        let is_diff = diff_pins.contains(&normalize_pad_number(&pin.number));
        let pin_pen = if is_diff { warn } else { pen };
        let pin_stroke = Stroke::new(if is_diff { 2.2 } else { 1.4 }, pin_pen);
        let rad = pin.rotation_deg.to_radians();
        let start = to_screen(pin.x_mm, pin.y_mm);
        let end = to_screen(
            pin.x_mm + pin.length_mm * rad.cos(),
            pin.y_mm + pin.length_mm * rad.sin(),
        );
        painter.line_segment([start, end], pin_stroke);
        painter.circle_stroke(start, if is_diff { 3.5 } else { 2.0 }, pin_stroke);
        let show_this_label =
            show_labels || is_diff || pin.number.trim() == "1" || last_pin_num == Some(pin.number.as_str());
        if show_this_label {
            let mid = start.lerp(end, 0.45);
            painter.text(
                mid + Vec2::new(0.0, -6.0),
                Align2::CENTER_CENTER,
                &pin.number,
                FontId::proportional(9.0),
                if is_diff { warn } else { colors.text },
            );
            if show_labels {
                let name = pin.name.trim();
                if !name.is_empty() && name != "~" && name != pin.number {
                    painter.text(
                        end + Vec2::new((rad.cos() as f32) * 7.0, -(rad.sin() as f32) * 6.0),
                        Align2::CENTER_CENTER,
                        name,
                        FontId::proportional(8.5),
                        if is_diff { warn } else { colors.muted },
                    );
                }
            }
        }
    }
    let unit_count = sym
        .geometry
        .pins
        .iter()
        .filter_map(|p| p.unit)
        .collect::<BTreeSet<_>>()
        .len();
    let unit_note = if unit_count > 1 {
        format!(" · {unit_count} 单元")
    } else {
        String::new()
    };
    painter.text(
        rect.left_bottom() + Vec2::new(5.0, -3.0),
        Align2::LEFT_BOTTOM,
        format!(
            "{}{unit_note} · {} 脚",
            if sym.is_native { "原生" } else { "目标" },
            sym.geometry.pins.len()
        ),
        FontId::proportional(9.0),
        colors.muted,
    );
}

fn draw_footprint_canvas(
    ui: &egui::Ui,
    rect: Rect,
    footprint: Option<&FootprintGeometry>,
    segments: &[GraphicSegment],
    label: &str,
    diff_pads: &BTreeSet<String>,
) {
    let colors = Palette::from(ui.visuals());
    let painter = ui.painter_at(rect);
    let pcb_bg = colors.board_canvas;
    painter.rect_filled(rect, 6, pcb_bg);
    painter.rect_stroke(
        rect,
        6,
        Stroke::new(1.0, colors.outline),
        egui::StrokeKind::Inside,
    );
    let Some(fp) = footprint.filter(|f| !f.pads.is_empty()) else {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "暂无封装焊盘",
            FontId::proportional(11.0),
            colors.muted,
        );
        return;
    };

    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for pad in &fp.pads {
        let half_w = pad.width_mm.max(0.1) * 0.5;
        let half_h = pad.height_mm.max(0.1) * 0.5;
        let rot = pad.rotation_deg.to_radians();
        let ex = half_w * rot.cos().abs() + half_h * rot.sin().abs();
        let ey = half_w * rot.sin().abs() + half_h * rot.cos().abs();
        min_x = min_x.min(pad.x_mm - ex);
        max_x = max_x.max(pad.x_mm + ex);
        min_y = min_y.min(pad.y_mm - ey);
        max_y = max_y.max(pad.y_mm + ey);
    }
    for seg in segments {
        min_x = min_x.min(seg.from_mm.0).min(seg.to_mm.0);
        max_x = max_x.max(seg.from_mm.0).max(seg.to_mm.0);
        min_y = min_y.min(seg.from_mm.1).min(seg.to_mm.1);
        max_y = max_y.max(seg.from_mm.1).max(seg.to_mm.1);
    }
    let span_x = (max_x - min_x).max(0.5);
    let span_y = (max_y - min_y).max(0.5);
    let inner = rect.shrink(18.0);
    let scale = (inner.width() as f64 / span_x).min(inner.height() as f64 / span_y) as f32;
    let cx = (min_x + max_x) * 0.5;
    let cy = (min_y + max_y) * 0.5;
    let to_screen = |x: f64, y: f64| -> Pos2 {
        Pos2::new(
            inner.center().x + ((x - cx) as f32) * scale,
            inner.center().y + ((y - cy) as f32) * scale,
        )
    };

    let crosshair_stroke = Stroke::new(0.6, colors.crosshair);
    painter.line_segment(
        [
            Pos2::new(rect.left(), inner.center().y),
            Pos2::new(rect.right(), inner.center().y),
        ],
        crosshair_stroke,
    );
    painter.line_segment(
        [
            Pos2::new(inner.center().x, rect.top()),
            Pos2::new(inner.center().x, rect.bottom()),
        ],
        crosshair_stroke,
    );

    // Draw silkscreen and fab outlines behind/around pads.
    let silk_stroke = Stroke::new(1.1, Color32::from_rgb(225, 232, 240));
    let fab_stroke = Stroke::new(0.7, Color32::from_rgb(130, 148, 170));
    for seg in segments {
        let a = to_screen(seg.from_mm.0, seg.from_mm.1);
        let b = to_screen(seg.to_mm.0, seg.to_mm.1);
        if seg.kicad_layer.contains("Silk") {
            painter.line_segment([a, b], silk_stroke);
        } else {
            painter.line_segment([a, b], fab_stroke);
        }
    }

    let show_numbers = fp.pads.len() <= 24;
    let last_pad_num = fp.pads.last().map(|p| p.number.trim());
    let hover_pos = ui.input(|i| i.pointer.hover_pos()).filter(|p| rect.contains(*p));
    let mut hovered_pad_tip: Option<String> = None;
    let warn = colors.warning;
    for pad in &fp.pads {
        let center = to_screen(pad.x_mm, pad.y_mm);
        let w = (pad.width_mm as f32 * scale).max(3.0);
        let h = (pad.height_mm as f32 * scale).max(3.0);
        let rot = pad.rotation_deg.rem_euclid(180.0);
        let (dw, dh) = if (rot - 90.0).abs() < 45.0 {
            (h, w)
        } else {
            (w, h)
        };
        let pad_rect = Rect::from_center_size(center, Vec2::new(dw, dh));
        let is_th = pad.is_through_hole();
        let is_diff = diff_pads.contains(&normalize_pad_number(&pad.number));
        let fill = if is_th {
            colors.through_pad
        } else {
            colors.smd_pad
        };
        let is_pin1 = pad.number.trim() == "1";
        match pad.shape {
            PadShape::Round => {
                painter.circle_filled(center, dw.min(dh) * 0.5, fill);
            }
            PadShape::Ellipse => {
                let r = (dw.min(dh) * 0.45).round() as u8;
                painter.rect_filled(pad_rect, r, fill);
            }
            _ => {
                let r = (dw.min(dh) * 0.14).clamp(1.0, 4.0).round() as u8;
                painter.rect_filled(pad_rect, r, fill);
            }
        }
        if is_th {
            let hole_w = pad
                .hole_diameter_mm
                .unwrap_or(pad.width_mm.min(pad.height_mm) * 0.45) as f32
                * scale;
            if let Some(slot_len) = pad.hole_slot_mm.filter(|s| *s > 0.0) {
                let hole_h = slot_len as f32 * scale;
                let (hw, hh) = if (rot - 90.0).abs() < 45.0 {
                    (hole_h, hole_w)
                } else {
                    (hole_w, hole_h)
                };
                let slot_rect = Rect::from_center_size(center, Vec2::new(hw.max(2.0), hh.max(2.0)));
                let r = (hw.min(hh) * 0.45).round() as u8;
                painter.rect_filled(slot_rect, r, pcb_bg);
            } else {
                painter.circle_filled(center, (hole_w * 0.5).max(1.5), pcb_bg);
            }
        }
        if is_diff {
            painter.rect_stroke(
                pad_rect.expand(2.0),
                2,
                Stroke::new(1.8, warn),
                egui::StrokeKind::Outside,
            );
        } else if is_pin1 {
            painter.rect_stroke(
                pad_rect.expand(1.5),
                2,
                Stroke::new(1.2, colors.pin_one),
                egui::StrokeKind::Outside,
            );
            // Distinct pin-1 silkscreen indicator dot at top-left corner of pad 1.
            painter.circle_filled(pad_rect.left_top() + Vec2::new(-3.5, -3.5), 2.3, colors.pin_one);
        }
        let show_this_num = show_numbers
            || is_pin1
            || is_diff
            || last_pad_num == Some(pad.number.trim());
        if show_this_num && !pad.number.trim().is_empty() {
            painter.text(
                center,
                Align2::CENTER_CENTER,
                pad.number.trim(),
                FontId::proportional(9.0),
                colors.pad_number,
            );
        }
        if hover_pos.is_some_and(|p| pad_rect.expand(3.0).contains(p)) {
            let kind = if is_th { "通孔" } else { "表贴" };
            let hole_info = match (pad.hole_diameter_mm, pad.hole_slot_mm) {
                (Some(d), Some(l)) if l > 0.0 => format!(" · 槽孔 {d:.2}×{l:.2}mm"),
                (Some(d), _) if is_th => format!(" · 钻孔 Ø{d:.2}mm"),
                _ => String::new(),
            };
            hovered_pad_tip = Some(format!(
                "焊盘 {} · {kind} · {:.2}×{:.2}mm{hole_info}",
                pad.number.trim(),
                pad.width_mm,
                pad.height_mm
            ));
        }
    }
    if let Some(tip) = hovered_pad_tip {
        egui::show_tooltip_at_pointer(ui.ctx(), ui.layer_id(), egui::Id::new("fp_pad_tip"), |ui| {
            ui.label(RichText::new(tip).size(11.0));
        });
    }
    // Compact dimension annotations along top edge.
    let dim_stroke = Stroke::new(0.8, Color32::from_rgb(160, 178, 200));
    let x0 = to_screen(min_x, min_y).x;
    let x1 = to_screen(max_x, min_y).x;
    let dim_y = rect.top() + 9.0;
    if (x1 - x0) > 22.0 {
        painter.line_segment([Pos2::new(x0, dim_y), Pos2::new(x1, dim_y)], dim_stroke);
        painter.line_segment([Pos2::new(x0, dim_y - 2.5), Pos2::new(x0, dim_y + 2.5)], dim_stroke);
        painter.line_segment([Pos2::new(x1, dim_y - 2.5), Pos2::new(x1, dim_y + 2.5)], dim_stroke);
        painter.text(
            Pos2::new((x0 + x1) * 0.5, dim_y - 1.0),
            Align2::CENTER_BOTTOM,
            format!("{span_x:.2}mm"),
            FontId::proportional(8.0),
            Color32::from_rgb(190, 204, 220),
        );
    }
    painter.text(
        rect.left_bottom() + Vec2::new(5.0, -3.0),
        Align2::LEFT_BOTTOM,
        format!("{label} · {} · {:.1}×{:.1}mm", fp.pads.len(), span_x, span_y),
        FontId::proportional(9.0),
        Color32::from_rgb(190, 204, 220),
    );
}

fn footprint_prefs_path(data_dir: &Path) -> PathBuf {
    data_dir.join("footprint-prefs.json")
}

fn load_footprint_pref(data_dir: &Path, package: &str) -> Option<String> {
    let key = package.trim().to_ascii_uppercase();
    if key.is_empty() {
        return None;
    }
    let raw = fs::read_to_string(footprint_prefs_path(data_dir)).ok()?;
    let map: BTreeMap<String, String> = serde_json::from_str(&raw).ok()?;
    map.get(&key).cloned()
}

pub(super) fn save_footprint_pref(data_dir: &Path, package: &str, reference: &str) -> bool {
    let key = package.trim().to_ascii_uppercase();
    if key.is_empty() {
        return false;
    }
    let path = footprint_prefs_path(data_dir);
    let mut map: BTreeMap<String, String> = fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    map.insert(key, reference.to_owned());
    let Ok(json) = serde_json::to_string_pretty(&map) else {
        return false;
    };
    fs::write(path, json).is_ok()
}

fn inspector_worker(
    req_rx: Receiver<InspectorRequest>,
    res_tx: Sender<InspectorMessage>,
    ctx: egui::Context,
) {
    while let Ok(req) = req_rx.recv() {
        match req {
            InspectorRequest::Shutdown => return,
            InspectorRequest::Load {
                data_dir,
                lcsc,
                package,
            } => {
                let mut latest = (data_dir, lcsc, package);
                while let Ok(next) = req_rx.try_recv() {
                    match next {
                        InspectorRequest::Shutdown => return,
                        InspectorRequest::Load {
                            data_dir,
                            lcsc,
                            package,
                        } => latest = (data_dir, lcsc, package),
                        other => {
                            handle_side_request(other, &res_tx);
                        }
                    }
                }
                let data = load_inspector_data_with_package(&latest.0, &latest.1, &latest.2);
                let _ = res_tx.send(InspectorMessage::Loaded(data));
                ctx.request_repaint();
            }
            other => {
                handle_side_request(other, &res_tx);
                ctx.request_repaint();
            }
        }
    }
}

fn handle_side_request(req: InspectorRequest, res_tx: &Sender<InspectorMessage>) {
    match req {
        InspectorRequest::LoadCandidate {
            lcsc,
            kind,
            library,
            asset_name,
            source_path,
            ..
        } => {
            let reference = format!("{library}:{asset_name}");
            let (sym, fp) = match kind {
                AssetKind::Symbol => (
                    load_native_symbol(Path::new(&source_path), &library, &asset_name),
                    None,
                ),
                AssetKind::Footprint => (
                    None,
                    load_native_footprint(Path::new(&source_path), &library, &asset_name),
                ),
                _ => (None, None),
            };
            let _ = res_tx.send(InspectorMessage::CandidateLoaded {
                lcsc,
                kind,
                reference,
                sym,
                fp,
            });
        }
        InspectorRequest::Rebind {
            data_dir,
            lcsc,
            package,
            kind,
            library,
            asset_name,
            remember_pref,
        } => {
            let reference = format!("{library}:{asset_name}");
            let mut error = None;
            let mut pref_saved = false;
            match CacheDb::open(data_dir.join("cache.db")) {
                Ok(cache) => {
                    if let Err(e) = cache.save_mapping(&lcsc, kind, &library, &asset_name, Utc::now())
                    {
                        error = Some(e.to_string());
                    } else if remember_pref && kind == AssetKind::Footprint {
                        pref_saved = save_footprint_pref(&data_dir, &package, &reference);
                    }
                }
                Err(e) => error = Some(e.to_string()),
            }
            let _ = res_tx.send(InspectorMessage::Rebound {
                lcsc,
                kind,
                reference,
                pref_saved,
                error,
            });
        }
        _ => {}
    }
}

fn parse_candidates(block: &Value) -> Vec<CandidateInfo> {
    let Some(arr) = block.get("candidates").and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|cand| {
            let library = cand.get("library").and_then(Value::as_str)?.to_owned();
            let asset_name = cand.get("asset_name").and_then(Value::as_str)?.to_owned();
            let source_path = cand
                .get("source_path")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let score = cand.get("score").and_then(Value::as_f64).unwrap_or(0.0);
            let confidence = cand
                .get("confidence")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let has_conflicts = cand
                .get("hard_conflicts")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty());
            let pin_swapped = cand
                .get("pin_swapped")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Some(CandidateInfo {
                library,
                asset_name,
                source_path,
                score,
                confidence,
                has_conflicts,
                pin_swapped,
            })
        })
        .collect()
}

#[cfg(test)]
pub(super) fn load_inspector_data(data_dir: &Path, lcsc: &str) -> InspectorData {
    load_inspector_data_with_package(data_dir, lcsc, "")
}

pub(super) fn load_inspector_data_with_package(
    data_dir: &Path,
    lcsc: &str,
    package: &str,
) -> InspectorData {
    let mut data = InspectorData {
        lcsc: lcsc.to_owned(),
        saved_fp_pref: load_footprint_pref(data_dir, package),
        ..Default::default()
    };
    let state_path = data_dir.join("resolutions").join(format!("{lcsc}.json"));
    let state: Option<Value> = fs::read_to_string(&state_path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok());
    let cache = CacheDb::open(data_dir.join("cache.db")).ok();

    if let Some(state) = state {
        data.has_resolution = true;
        if let Some(sym) = state.get("symbol") {
            data.symbol.status = sym
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("missing")
                .to_owned();
            data.symbol.note = sym
                .get("note")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            data.symbol.candidates = parse_candidates(sym);
            let chosen = sym.get("selected").filter(|v| !v.is_null()).or_else(|| {
                sym.get("candidates")
                    .and_then(Value::as_array)
                    .and_then(|a| a.first())
            });
            if let Some(cand) = chosen {
                if let (Some(lib), Some(name)) = (
                    cand.get("library").and_then(Value::as_str),
                    cand.get("asset_name").and_then(Value::as_str),
                ) {
                    data.symbol.reference = Some(format!("{lib}:{name}"));
                    if let Some(path) = cand.get("source_path").and_then(Value::as_str) {
                        data.symbol.native_sym = load_native_symbol(Path::new(path), lib, name);
                    }
                }
            }
        }
        if let Some(fp) = state.get("footprint") {
            data.footprint.status = fp
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("missing")
                .to_owned();
            data.footprint.note = fp
                .get("note")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            data.footprint.candidates = parse_candidates(fp);
            let chosen = fp.get("selected").filter(|v| !v.is_null()).or_else(|| {
                fp.get("candidates")
                    .and_then(Value::as_array)
                    .and_then(|a| a.first())
            });
            if let Some(cand) = chosen {
                if let (Some(lib), Some(name)) = (
                    cand.get("library").and_then(Value::as_str),
                    cand.get("asset_name").and_then(Value::as_str),
                ) {
                    data.footprint.reference = Some(format!("{lib}:{name}"));
                    if let Some(path) = cand.get("source_path").and_then(Value::as_str) {
                        data.footprint.native_fp =
                            load_native_footprint(Path::new(path), lib, name);
                    }
                }
            }
        }
        if let Some(cache) = &cache {
            if let Some(uuid) = state.get("symbol_doc_uuid").and_then(Value::as_str) {
                if let Ok(Some(doc)) = cache.get_document(uuid) {
                    if let Ok(parsed) = parse_symbol_document(&doc.data_str, &doc.display_title) {
                        data.symbol.target_sym = Some(SymbolGraphics::from_easyeda(parsed));
                    }
                }
            }
            if let Some(uuid) = state.get("footprint_doc_uuid").and_then(Value::as_str) {
                if let Ok(Some(doc)) = cache.get_document(uuid) {
                    if let Ok(parsed) = parse_footprint_document(&doc.data_str, &doc.display_title)
                    {
                        data.footprint.target_fp = Some(parsed.geometry);
                        data.footprint.target_fp_segments = parsed.segments;
                    }
                }
            }
        }
    }

    if data.symbol.target_sym.is_none() {
        let p = data_dir.join("targets").join(lcsc).join("symbol.json");
        if let Ok(bytes) = fs::read(p) {
            if let Ok(doc) = lcsc_api_client::parse_easyeda_document_json(&bytes) {
                if let Ok(parsed) = parse_symbol_document(&doc.data_str, &doc.display_title) {
                    data.symbol.target_sym = Some(SymbolGraphics::from_easyeda(parsed));
                }
            }
        }
    }
    if data.footprint.target_fp.is_none() {
        let p = data_dir.join("targets").join(lcsc).join("footprint.json");
        if let Ok(bytes) = fs::read(p) {
            if let Ok(doc) = lcsc_api_client::parse_easyeda_document_json(&bytes) {
                if let Ok(parsed) = parse_footprint_document(&doc.data_str, &doc.display_title) {
                    data.footprint.target_fp = Some(parsed.geometry);
                    data.footprint.target_fp_segments = parsed.segments;
                }
            }
        }
    }

    data
}

fn load_native_symbol(path: &Path, library: &str, name: &str) -> Option<SymbolGraphics> {
    let text = fs::read_to_string(path).ok()?;
    let path_str = path.to_string_lossy();
    let index = library_from_texts("preview", &[(library, path_str.as_ref(), &text)], &[]).ok()?;
    let found = index.find_symbol(&format!("{library}:{name}"))?;
    Some(SymbolGraphics::from_native(found.geometry()))
}

fn load_native_footprint(path: &Path, library: &str, name: &str) -> Option<FootprintGeometry> {
    let text = fs::read_to_string(path).ok()?;
    let path_str = path.to_string_lossy();
    let index = library_from_texts("preview", &[], &[(library, path_str.as_ref(), &text)]).ok()?;
    let found = index.find_footprint(&format!("{library}:{name}"))?;
    Some(found.geometry())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lcsc_domain::{PadGeometry, PadLayer, SymbolPin};

    #[test]
    fn loads_resolution_and_easyeda_target_preview() {
        let dir = tempfile::tempdir().unwrap();
        let res_dir = dir.path().join("resolutions");
        fs::create_dir_all(&res_dir).unwrap();
        let target_dir = dir.path().join("targets").join("C25804");
        fs::create_dir_all(&target_dir).unwrap();

        let fx = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/easyeda");
        fs::copy(fx.join("sym-R0603.json"), target_dir.join("symbol.json")).unwrap();
        fs::copy(fx.join("fp-R0603.json"), target_dir.join("footprint.json")).unwrap();

        let data = load_inspector_data(dir.path(), "C25804");
        assert!(data.symbol.target_sym.is_some());
        assert!(data.footprint.target_fp.is_some());
        assert_eq!(data.symbol.target_sym.unwrap().geometry.pins.len(), 2);
        assert_eq!(data.footprint.target_fp.unwrap().pads.len(), 2);
    }

    #[test]
    fn computes_symbol_and_footprint_diffs_and_persists_pref() {
        let native_sym = SymbolGeometry {
            name: "D".into(),
            designator: "D".into(),
            pins: vec![
                SymbolPin {
                    number: "1".into(),
                    name: "K".into(),
                    electrical_type: "passive".into(),
                    x_mm: -2.54,
                    y_mm: 0.0,
                    rotation_deg: 0.0,
                    length_mm: 2.54,
                    unit: None,
                },
                SymbolPin {
                    number: "2".into(),
                    name: "A".into(),
                    electrical_type: "passive".into(),
                    x_mm: 2.54,
                    y_mm: 0.0,
                    rotation_deg: 180.0,
                    length_mm: 2.54,
                    unit: None,
                },
            ],
        };
        let mut swapped = native_sym.clone();
        swapped.pins[0].name = "A".into();
        swapped.pins[1].name = "K".into();
        let sdiff = compute_symbol_diff(&native_sym, &swapped);
        assert!(sdiff.has_diff);
        assert_eq!(sdiff.keys.len(), 2);

        let mut same_cathode = native_sym.clone();
        same_cathode.pins[0].name = "C".into();
        assert!(!compute_symbol_diff(&native_sym, &same_cathode).has_diff);

        let native_fp = FootprintGeometry {
            name: "R_0603".into(),
            pads: vec![
                PadGeometry {
                    number: "1".into(),
                    x_mm: -0.8,
                    y_mm: 0.0,
                    rotation_deg: 0.0,
                    width_mm: 0.8,
                    height_mm: 0.9,
                    shape: PadShape::Rect,
                    layer: PadLayer::Top,
                    hole_diameter_mm: None,
                    hole_slot_mm: None,
                },
                PadGeometry {
                    number: "2".into(),
                    x_mm: 0.8,
                    y_mm: 0.0,
                    rotation_deg: 0.0,
                    width_mm: 0.8,
                    height_mm: 0.9,
                    shape: PadShape::Rect,
                    layer: PadLayer::Top,
                    hole_diameter_mm: None,
                    hole_slot_mm: None,
                },
            ],
        };
        let mut th_fp = native_fp.clone();
        th_fp.pads[0].hole_diameter_mm = Some(0.5);
        th_fp.pads[0].layer = PadLayer::Multi;
        let fdiff = compute_footprint_diff(&native_fp, &th_fp);
        assert!(fdiff.has_diff);
        assert!(fdiff.keys.contains("1"));

        let dir = tempfile::tempdir().unwrap();
        assert!(save_footprint_pref(dir.path(), "SOD-123", "Diode_SMD:D_SOD-123"));
        assert_eq!(
            load_footprint_pref(dir.path(), "sod-123").as_deref(),
            Some("Diode_SMD:D_SOD-123")
        );
    }
}
