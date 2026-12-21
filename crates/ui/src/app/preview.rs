//! Live product-image preview for the hovered thumbnail.
//!
//! This module deliberately keeps **no cache**: every hover fetches the LCSC
//! detail and product photo again on a dedicated background thread, decodes
//! and downsizes the bytes there, and hands one small RGBA image to the UI
//! thread. Leaving the thumbnail cancels the generation and drops the GPU
//! texture immediately; stale responses are discarded on arrival.

use std::io::Cursor;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, ColorImage, FontId, Layout, Pos2, Rect, RichText, Stroke,
    TextureHandle, TextureOptions, Vec2,
};
use lcsc_api_client::{ApiClient, ApiError, HttpTransport, ReqwestTransport};
use lcsc_domain::ComponentDetail;

use super::{ui_trace, Palette};

/// How long the pointer must stay on a thumbnail before a request starts.
const DWELL: Duration = Duration::from_millis(260);
/// Network timeout for one live preview (detail + image bytes).
const NETWORK_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
/// Bounds for decoding hostile/corrupt image payloads.
const MAX_DECODE_SIDE: u32 = 4096;
const MAX_DECODE_ALLOC: u64 = 64 * 1024 * 1024;
/// Longest side of the texture kept while the popup is visible.
const TEXTURE_MAX_SIDE: u32 = 360;
const IMAGE_SIDE: f32 = 256.0;
const POPUP_PADDING: f32 = 10.0;
const POPUP_WIDTH: f32 = IMAGE_SIDE + POPUP_PADDING * 2.0;
const POPUP_HEIGHT_ESTIMATE: f32 = 312.0;
const EDGE_GAP: f32 = 8.0;
const POPUP_ID: &str = "product-image-preview-popup";

#[derive(Debug)]
pub(super) struct HoverTarget {
    pub code: String,
    pub mpn: String,
    pub brand: String,
    pub anchor: Rect,
}

struct HoverEdge {
    code: String,
    mpn: String,
    brand: String,
    anchor: Rect,
    since: Instant,
}

struct PreviewDisplay {
    generation: u64,
    code: String,
    mpn: String,
    brand: String,
    anchor: Rect,
    started: Instant,
    stage: PreviewStage,
}

enum PreviewStage {
    Pending,
    /// Immediate enlargement of the session-cached inline thumbnail while
    /// the higher-resolution live fetch is still in flight.
    Inline(TextureHandle),
    Ready(TextureHandle),
    Failed(String),
    Offline,
}

#[cfg(test)]
impl PreviewStage {
    fn name(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Inline(_) => "inline",
            Self::Ready(_) => "ready",
            Self::Failed(_) => "failed",
            Self::Offline => "offline",
        }
    }
}

enum PreviewRequest {
    Fetch { generation: u64, lcsc: String },
    Shutdown,
}

enum PreviewResponse {
    Ready {
        generation: u64,
        lcsc: String,
        image: ColorImage,
        source: String,
    },
    Failed {
        generation: u64,
        lcsc: String,
        message: String,
    },
}

pub(super) struct PreviewController {
    request_tx: Option<Sender<PreviewRequest>>,
    response_rx: Receiver<PreviewResponse>,
    cancel: Arc<AtomicU64>,
    generation: u64,
    offline: bool,
    dwell: Duration,
    hover: Option<HoverEdge>,
    shown: Option<PreviewDisplay>,
}

impl PreviewController {
    pub(super) fn new(ctx: &egui::Context, offline: bool) -> Self {
        let (request_tx, request_rx) = mpsc::channel();
        let (response_tx, response_rx) = mpsc::channel();
        let cancel = Arc::new(AtomicU64::new(1));
        let mut request_tx = Some(request_tx);
        if offline {
            // No thread and no network in offline mode; the hover popup
            // explains that live images were intentionally not requested.
            request_tx = None;
        } else {
            let transport =
                ReqwestTransport::new(NETWORK_TIMEOUT, MAX_IMAGE_BYTES).map(ApiClient::new);
            match transport {
                Ok(api) => {
                    let worker_ctx = ctx.clone();
                    let worker_cancel = cancel.clone();
                    let spawned = thread::Builder::new()
                        .name("lcsc-picker-preview".to_owned())
                        .spawn(move || {
                            preview_worker_main(
                                api,
                                request_rx,
                                response_tx,
                                worker_ctx,
                                worker_cancel,
                            );
                        });
                    if spawned.is_err() {
                        request_tx = None;
                    }
                }
                Err(_) => {
                    request_tx = None;
                }
            }
        }
        Self {
            request_tx,
            response_rx,
            cancel,
            generation: 1,
            offline,
            dwell: DWELL,
            hover: None,
            shown: None,
        }
    }

    /// Non-blocking receive of a decoded image or failure from the preview
    /// worker. Stale generations are dropped (including their RGBA buffers)
    /// without ever uploading a texture.
    pub(super) fn poll(&mut self, ctx: &egui::Context) {
        while let Ok(response) = self.response_rx.try_recv() {
            match response {
                PreviewResponse::Ready {
                    generation,
                    lcsc,
                    image,
                    source,
                } => {
                    let Some(shown) = self.shown.as_mut() else {
                        continue;
                    };
                    if shown.generation != generation || shown.code != lcsc {
                        continue;
                    }
                    let size = image.size;
                    let texture = ctx.load_texture(
                        format!("part-preview-{lcsc}-{generation}"),
                        image,
                        TextureOptions::LINEAR,
                    );
                    shown.stage = PreviewStage::Ready(texture);
                    ui_trace(format!(
                        "preview ready id={generation} code={lcsc} {}x{} source={source}",
                        size[0], size[1]
                    ));
                }
                PreviewResponse::Failed {
                    generation,
                    lcsc,
                    message,
                } => {
                    let Some(shown) = self.shown.as_mut() else {
                        continue;
                    };
                    if shown.generation != generation || shown.code != lcsc {
                        continue;
                    }
                    ui_trace(format!(
                        "preview failed id={generation} code={lcsc}: {message}"
                    ));
                    // A cached inline photo is already on screen; keep it
                    // instead of replacing a usable picture with an error.
                    if !matches!(shown.stage, PreviewStage::Inline(_)) {
                        shown.stage = PreviewStage::Failed(message);
                    }
                }
            }
        }
    }

    /// Advance the hover state machine after the workspace has been drawn.
    /// `hovered` is `Some` only for the thumbnail currently under the pointer.
    pub(super) fn update(
        &mut self,
        ctx: &egui::Context,
        hovered: Option<HoverTarget>,
        blocked: bool,
        inline: Option<&TextureHandle>,
    ) {
        let hovered = if blocked { None } else { hovered };
        let same_code = match (&self.hover, &hovered) {
            (Some(old), Some(new)) => old.code == new.code,
            _ => false,
        };
        if same_code {
            let old_since = self
                .hover
                .as_ref()
                .map_or_else(Instant::now, |old| old.since);
            if let Some(new) = hovered {
                // Scrolling moves the row under the pointer: keep the hover
                // session, but let the popup follow its thumbnail.
                self.hover = Some(HoverEdge {
                    code: new.code,
                    mpn: new.mpn,
                    brand: new.brand,
                    anchor: new.anchor,
                    since: old_since,
                });
                if let Some(shown) = self.shown.as_mut() {
                    shown.anchor = new.anchor;
                }
            }
        } else if let Some(new) = hovered {
            self.invalidate("hover changed");
            self.hover = Some(HoverEdge {
                code: new.code,
                mpn: new.mpn,
                brand: new.brand,
                anchor: new.anchor,
                since: Instant::now(),
            });
        } else {
            if self.hover.take().is_some() || self.shown.is_some() {
                self.invalidate("hover left");
            }
        }

        if let Some(shown) = &mut self.shown {
            // In photo-thumbnail mode the real image is already cached for
            // this session: enlarge it immediately instead of waiting for
            // the high-resolution network upgrade.
            if let Some(texture) = inline {
                if !matches!(
                    shown.stage,
                    PreviewStage::Ready(_) | PreviewStage::Inline(_)
                ) {
                    shown.stage = PreviewStage::Inline(texture.clone());
                    ui_trace(format!(
                        "preview inline id={} code={}",
                        shown.generation, shown.code
                    ));
                }
            }
            // Safety net if the worker thread were to die without a response.
            if matches!(shown.stage, PreviewStage::Pending)
                && shown.started.elapsed() > NETWORK_TIMEOUT + Duration::from_secs(4)
            {
                shown.stage = PreviewStage::Failed("请求超时，移开后重新悬停可重试".to_owned());
                self.generation = self.generation.wrapping_add(1).max(1);
                self.cancel.store(self.generation, Ordering::Relaxed);
            }
            return;
        }
        let Some(hover) = &self.hover else {
            return;
        };
        let elapsed = hover.since.elapsed();
        if elapsed < self.dwell {
            // Ensure the popup appears on time even if the pointer is still.
            ctx.request_repaint_after(self.dwell - elapsed);
            return;
        }

        let generation = self.generation;
        let base = PreviewDisplay {
            generation,
            code: hover.code.clone(),
            mpn: hover.mpn.clone(),
            brand: hover.brand.clone(),
            anchor: hover.anchor,
            started: Instant::now(),
            stage: inline.map_or(PreviewStage::Pending, |texture| {
                PreviewStage::Inline(texture.clone())
            }),
        };
        if self.offline {
            let code = base.code.clone();
            self.shown = Some(PreviewDisplay {
                stage: PreviewStage::Offline,
                ..base
            });
            ui_trace(format!("preview offline id={generation} code={code}"));
            return;
        }
        let Some(tx) = &self.request_tx else {
            self.shown = Some(if matches!(base.stage, PreviewStage::Inline(_)) {
                base
            } else {
                PreviewDisplay {
                    stage: PreviewStage::Failed("当前无法启动实时图片预览".to_owned()),
                    ..base
                }
            });
            return;
        };
        match tx.send(PreviewRequest::Fetch {
            generation,
            lcsc: base.code.clone(),
        }) {
            Ok(()) => {
                ui_trace(format!(
                    "preview request id={generation} code={}",
                    base.code
                ));
                self.shown = Some(base);
            }
            Err(_) => {
                self.shown = Some(if matches!(base.stage, PreviewStage::Inline(_)) {
                    base
                } else {
                    PreviewDisplay {
                        stage: PreviewStage::Failed("图片预览线程已退出".to_owned()),
                        ..base
                    }
                });
            }
        }
    }

    /// Draw the floating card above the workspace. The area is deliberately
    /// non-interactable so it never steals hover from the thumbnail and is
    /// painted only while the hover state machine keeps `shown` alive.
    pub(super) fn show_popup(&self, ctx: &egui::Context) {
        let Some(shown) = &self.shown else {
            return;
        };
        let screen = ctx.screen_rect();
        let mut x = shown.anchor.right() + 10.0;
        if x + POPUP_WIDTH > screen.right() - EDGE_GAP {
            x = shown.anchor.left() - 10.0 - POPUP_WIDTH;
        }
        let max_x = (screen.right() - POPUP_WIDTH - EDGE_GAP).max(screen.left() + EDGE_GAP);
        let x = x.clamp(screen.left() + EDGE_GAP, max_x);
        let max_y =
            (screen.bottom() - POPUP_HEIGHT_ESTIMATE - EDGE_GAP).max(screen.top() + EDGE_GAP);
        let y = (shown.anchor.center().y - POPUP_HEIGHT_ESTIMATE * 0.5)
            .clamp(screen.top() + EDGE_GAP, max_y);

        egui::Area::new(egui::Id::new(POPUP_ID))
            .order(egui::Order::Tooltip)
            .fixed_pos(Pos2::new(x, y))
            .interactable(false)
            .show(ctx, |ui| {
                draw_popup_card(ui, shown);
            });
    }

    fn invalidate(&mut self, reason: &str) {
        self.generation = self.generation.wrapping_add(1).max(1);
        self.cancel.store(self.generation, Ordering::Relaxed);
        if let Some(old) = self.shown.take() {
            ui_trace(format!(
                "preview cleared id={} code={} reason={reason}",
                old.generation, old.code
            ));
            // `old` (including its TextureHandle) is dropped right here.
        }
    }

    #[cfg(test)]
    pub(super) fn test_is_hovering(&self) -> bool {
        self.hover.is_some()
    }

    #[cfg(test)]
    pub(super) fn test_is_showing(&self) -> bool {
        self.shown.is_some()
    }

    #[cfg(test)]
    pub(super) fn test_stage(&self) -> &'static str {
        self.shown
            .as_ref()
            .map_or("none", |shown| shown.stage.name())
    }

    #[cfg(test)]
    pub(super) fn test_anchor(&self) -> Option<Rect> {
        self.hover.as_ref().map(|hover| hover.anchor)
    }

    #[cfg(test)]
    pub(super) fn test_has_texture(&self) -> bool {
        self.shown
            .as_ref()
            .is_some_and(|shown| matches!(shown.stage, PreviewStage::Ready(_)))
    }
}

impl Drop for PreviewController {
    fn drop(&mut self) {
        self.generation = self.generation.wrapping_add(1).max(1);
        self.cancel.store(self.generation, Ordering::Relaxed);
        self.hover = None;
        self.shown = None;
        if let Some(tx) = &self.request_tx {
            let _ = tx.send(PreviewRequest::Shutdown);
        }
    }
}

fn draw_popup_card(ui: &mut egui::Ui, shown: &PreviewDisplay) {
    let colors = Palette::from(ui.visuals());
    let frame = egui::Frame::NONE
        .fill(colors.raised)
        .stroke(Stroke::new(1.0, colors.outline))
        .corner_radius(8)
        .inner_margin(POPUP_PADDING)
        .shadow(egui::Shadow {
            offset: [0, 5],
            blur: 18,
            spread: 0,
            color: colors.shadow,
        });
    frame.show(ui, |ui| {
        ui.set_width(IMAGE_SIDE);
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(IMAGE_SIDE), egui::Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 5, colors.inset);
        painter.rect_stroke(
            rect,
            5,
            Stroke::new(1.0, colors.divider),
            egui::StrokeKind::Inside,
        );
        match &shown.stage {
            PreviewStage::Ready(texture) | PreviewStage::Inline(texture) => {
                let size = texture.size_vec2();
                if size.x > 0.0 && size.y > 0.0 {
                    let scale = (IMAGE_SIDE / size.x).min(IMAGE_SIDE / size.y);
                    let fitted = Rect::from_center_size(rect.center(), size * scale);
                    painter.image(
                        texture.id(),
                        fitted,
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                        Palette::PHOTO_TINT,
                    );
                }
            }
            PreviewStage::Pending => {
                paint_placeholder(
                    ui,
                    rect,
                    "正在获取实拍图…",
                    "悬停期间实时联网加载",
                    "不写入缓存",
                    colors.accent,
                );
            }
            PreviewStage::Failed(message) => {
                paint_placeholder(
                    ui,
                    rect,
                    "实拍图暂不可用",
                    message,
                    "移开后重新悬停可重试",
                    colors.error,
                );
            }
            PreviewStage::Offline => {
                paint_placeholder(
                    ui,
                    rect,
                    "离线模式未加载实拍图",
                    "本次以 --offline 启动，未发起网络请求",
                    "移除该参数后悬停即可实时获取",
                    colors.muted,
                );
            }
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let caption_width = (IMAGE_SIDE - 54.0).max(80.0);
            ui.allocate_ui_with_layout(
                Vec2::new(caption_width, 34.0),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_max_width(caption_width);
                    ui.spacing_mut().item_spacing.y = 1.0;
                    let title = if shown.mpn.trim().is_empty() {
                        shown.code.as_str()
                    } else {
                        shown.mpn.as_str()
                    };
                    ui.add(
                        egui::Label::new(
                            RichText::new(title).size(13.0).strong().color(colors.text),
                        )
                        .truncate(),
                    )
                    .on_hover_text(title);
                    let sub = if shown.brand.trim().is_empty() {
                        shown.code.clone()
                    } else {
                        format!("{} · {}", shown.code, shown.brand)
                    };
                    ui.add(
                        egui::Label::new(RichText::new(&sub).size(11.0).color(colors.muted))
                            .truncate(),
                    )
                    .on_hover_text(sub);
                },
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (tag, color) = match &shown.stage {
                    PreviewStage::Ready(_) | PreviewStage::Inline(_) => ("实拍图", colors.accent),
                    PreviewStage::Pending => ("加载中", colors.muted),
                    PreviewStage::Failed(_) => ("不可用", colors.error),
                    PreviewStage::Offline => ("离线", colors.muted),
                };
                ui.label(RichText::new(tag).size(11.0).color(color));
            });
        });
    });
}

fn paint_placeholder(
    ui: &mut egui::Ui,
    rect: Rect,
    title: &str,
    detail: &str,
    hint: &str,
    title_color: Color32,
) {
    let colors = Palette::from(ui.visuals());
    let painter = ui.painter_at(rect);
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        title,
        FontId::proportional(13.0),
        title_color,
    );
    let mut body = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(Rect::from_min_size(
                Pos2::new(rect.left() + 18.0, rect.top() + 152.0),
                Vec2::new(IMAGE_SIDE - 36.0, 90.0),
            ))
            .layout(Layout::top_down(Align::Center)),
    );
    body.spacing_mut().item_spacing.y = 4.0;
    body.add(egui::Label::new(
        RichText::new(detail).size(11.5).color(colors.muted),
    ));
    if !hint.is_empty() {
        body.add(egui::Label::new(
            RichText::new(hint).size(11.0).color(colors.muted),
        ));
    }
}

fn has_image(detail: &ComponentDetail) -> bool {
    detail
        .min_image
        .as_deref()
        .is_some_and(|url| !url.trim().is_empty())
        || detail
            .big_image_access_id
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty())
}

fn friendly_api_error(error: &ApiError) -> String {
    match error {
        ApiError::Offline => "离线模式不加载网络图片".to_owned(),
        ApiError::Transport(_) => "网络不可用或请求超时".to_owned(),
        ApiError::RateLimited { .. } => "请求过于频繁，请稍后再试".to_owned(),
        ApiError::NotFound(_) | ApiError::InvalidInput(_) => "未找到该元件的在线详情".to_owned(),
        ApiError::InvalidFile(message) if message.contains("图片候选均不可用") => {
            "该元件暂无可用实拍图".to_owned()
        }
        ApiError::InvalidFile(_) => "下载内容不是有效图片".to_owned(),
        ApiError::TooLarge { .. } => "图片文件过大".to_owned(),
        ApiError::InvalidResponse(_) | ApiError::Business { .. } | ApiError::Http { .. } => {
            "在线详情或图片服务暂时不可用".to_owned()
        }
    }
}

/// Decode an untrusted JPEG/PNG/BMP (features enabled in Cargo.toml), enforce
/// allocation limits, and downscale on the worker thread. The returned
/// `ColorImage` is the only image state handed to the UI thread.
pub(super) fn decode_live_image(bytes: &[u8], max_side: u32) -> Result<ColorImage, String> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| "无法识别图片格式".to_owned())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODE_SIDE);
    limits.max_image_height = Some(MAX_DECODE_SIDE);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits);
    let decoded = reader
        .decode()
        .map_err(|_| "图片解码失败（格式不支持或数据损坏）".to_owned())?;
    let scaled = decoded.thumbnail(max_side, max_side);
    let rgba = scaled.to_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return Err("图片尺寸无效".to_owned());
    }
    Ok(ColorImage::from_rgba_unmultiplied(
        [width as usize, height as usize],
        rgba.as_raw(),
    ))
}

pub(super) enum FetchOutcome {
    Ready { image: ColorImage, source: String },
    Failed(String),
    Stale,
}

pub(super) fn fetch_live_image<T: HttpTransport>(
    api: &ApiClient<T>,
    lcsc: &str,
    cancel: &AtomicU64,
    generation: u64,
    max_side: u32,
) -> FetchOutcome {
    let stale = || cancel.load(Ordering::Relaxed) != generation;
    let detail = match api.get_detail(lcsc) {
        Ok(detail) => detail,
        Err(error) => {
            return if stale() {
                FetchOutcome::Stale
            } else {
                FetchOutcome::Failed(friendly_api_error(&error))
            };
        }
    };
    if stale() {
        return FetchOutcome::Stale;
    }
    if !has_image(&detail) {
        return FetchOutcome::Failed("该元件暂无在线实拍图".to_owned());
    }
    let download = match api.download_image(&detail) {
        Ok(download) => download,
        Err(error) => {
            return if stale() {
                FetchOutcome::Stale
            } else {
                FetchOutcome::Failed(friendly_api_error(&error))
            };
        }
    };
    if stale() {
        return FetchOutcome::Stale;
    }
    match decode_live_image(&download.bytes, max_side) {
        Ok(image) => FetchOutcome::Ready {
            image,
            source: download.source,
        },
        Err(message) => FetchOutcome::Failed(message),
    }
}

/// Background preview worker: owns the HTTP client, decodes on its own
/// thread, sends at most one image to the UI, and never persists bytes.
fn preview_worker_main<T: HttpTransport + 'static>(
    api: ApiClient<T>,
    request_rx: Receiver<PreviewRequest>,
    response_tx: Sender<PreviewResponse>,
    ctx: egui::Context,
    cancel: Arc<AtomicU64>,
) {
    loop {
        let mut fetch = match request_rx.recv() {
            Ok(PreviewRequest::Fetch { generation, lcsc }) => (generation, lcsc),
            Ok(PreviewRequest::Shutdown) | Err(_) => break,
        };
        // Coalesce queued requests: only the newest hover matters.
        loop {
            match request_rx.try_recv() {
                Ok(PreviewRequest::Fetch { generation, lcsc }) => fetch = (generation, lcsc),
                Ok(PreviewRequest::Shutdown) | Err(TryRecvError::Disconnected) => return,
                Err(TryRecvError::Empty) => break,
            }
        }
        let (generation, lcsc) = fetch;
        if cancel.load(Ordering::Relaxed) != generation {
            ui_trace(format!(
                "preview skip stale request id={generation} code={lcsc}"
            ));
            continue;
        }
        ui_trace(format!("preview fetch start id={generation} code={lcsc}"));
        let response = match fetch_live_image(&api, &lcsc, &cancel, generation, TEXTURE_MAX_SIDE) {
            FetchOutcome::Stale => {
                ui_trace(format!(
                    "preview fetch canceled id={generation} code={lcsc}"
                ));
                continue;
            }
            FetchOutcome::Ready { image, source } => {
                let size = image.size;
                ui_trace(format!(
                    "preview fetch ready id={generation} code={lcsc} {}x{} source={source}",
                    size[0], size[1]
                ));
                PreviewResponse::Ready {
                    generation,
                    lcsc: lcsc.clone(),
                    image,
                    source,
                }
            }
            FetchOutcome::Failed(message) => {
                ui_trace(format!(
                    "preview fetch failed id={generation} code={lcsc}: {message}"
                ));
                PreviewResponse::Failed {
                    generation,
                    lcsc: lcsc.clone(),
                    message,
                }
            }
        };
        if cancel.load(Ordering::Relaxed) != generation {
            ui_trace(format!(
                "preview drop late response id={generation} code={lcsc}"
            ));
            continue;
        }
        if response_tx.send(response).is_err() {
            break;
        }
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lcsc_api_client::{HttpRequest, HttpResponse};
    use std::sync::atomic::AtomicUsize;

    const DETAIL_C25804: &[u8] =
        include_bytes!("../../../../tests/fixtures/catalog/detail-C25804.json");
    const PHOTO_C25804: &[u8] =
        include_bytes!("../../../../tests/fixtures/images/C25804-front.jpg");
    const BIG_ID: &str = "8821087581136486400";

    struct FakeTransport {
        calls: Arc<AtomicUsize>,
        fail_image: bool,
    }

    impl HttpTransport for FakeTransport {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, ApiError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            let body = if request.url.contains("getComponentDetail") {
                DETAIL_C25804.to_vec()
            } else if request.url.ends_with(BIG_ID) && !self.fail_image {
                PHOTO_C25804.to_vec()
            } else if request.url.ends_with(BIG_ID) {
                b"<html>edge cache error</html>".to_vec()
            } else {
                Vec::new()
            };
            let status = if body.is_empty() { 404 } else { 200 };
            Ok(HttpResponse {
                status,
                headers: vec![],
                body,
            })
        }
    }

    fn fake_api(fail_image: bool) -> (ApiClient<FakeTransport>, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let api = ApiClient::new(FakeTransport {
            calls: calls.clone(),
            fail_image,
        });
        (api, calls)
    }

    fn target(code: &str, anchor: Rect) -> HoverTarget {
        HoverTarget {
            code: code.to_owned(),
            mpn: "TEST-MPN".to_owned(),
            brand: "TEST".to_owned(),
            anchor,
        }
    }

    fn anchor() -> Rect {
        Rect::from_min_size(Pos2::new(240.0, 280.0), Vec2::splat(42.0))
    }

    #[test]
    fn decodes_real_product_jpeg_and_downscales_for_the_popup() {
        let image = decode_live_image(PHOTO_C25804, TEXTURE_MAX_SIDE).unwrap();
        assert!(image.size[0] <= TEXTURE_MAX_SIDE as usize);
        assert!(image.size[1] <= TEXTURE_MAX_SIDE as usize);
        assert!(image.size[0] > 0 && image.size[1] > 0);
        assert_eq!(image.pixels.len(), image.size[0] * image.size[1]);
        // The real C25804 photo is a portrait-ish product image with
        // non-uniform pixels; make sure the decode produced actual content.
        let first = image.pixels[0];
        assert!(
            image.pixels.iter().any(|pixel| *pixel != first),
            "decoded image must not be a flat placeholder"
        );
        assert_eq!(
            decode_live_image(b"<html>not an image</html>", TEXTURE_MAX_SIDE).unwrap_err(),
            "图片解码失败（格式不支持或数据损坏）"
        );
        assert!(decode_live_image(b"\x89PNG\r\n\x1a\ntruncated", TEXTURE_MAX_SIDE).is_err());
    }

    #[test]
    fn worker_fetches_detail_and_photo_live_and_returns_decoded_image() {
        let (api, calls) = fake_api(false);
        let (request_tx, request_rx) = mpsc::channel();
        let (response_tx, response_rx) = mpsc::channel();
        let cancel = Arc::new(AtomicU64::new(7));
        let worker = thread::spawn(move || {
            preview_worker_main(
                api,
                request_rx,
                response_tx,
                egui::Context::default(),
                cancel,
            );
        });
        request_tx
            .send(PreviewRequest::Fetch {
                generation: 7,
                lcsc: "C25804".to_owned(),
            })
            .unwrap();
        match response_rx.recv_timeout(Duration::from_secs(3)).unwrap() {
            PreviewResponse::Ready {
                generation,
                lcsc,
                image,
                source,
            } => {
                assert_eq!(generation, 7);
                assert_eq!(lcsc, "C25804");
                assert_eq!(source, format!("jlc_file:{BIG_ID}"));
                assert!(image.size[0] <= TEXTURE_MAX_SIDE as usize);
                assert!(image.size[1] <= TEXTURE_MAX_SIDE as usize);
            }
            PreviewResponse::Failed { message, .. } => panic!("unexpected failure: {message}"),
        }
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        request_tx.send(PreviewRequest::Shutdown).unwrap();
        worker.join().unwrap();
    }

    #[test]
    fn canceled_hover_never_starts_network_or_returns_image() {
        let (api, calls) = fake_api(false);
        let (request_tx, request_rx) = mpsc::channel();
        let (response_tx, response_rx) = mpsc::channel();
        let cancel = Arc::new(AtomicU64::new(2));
        let worker_cancel = cancel.clone();
        let worker = thread::spawn(move || {
            preview_worker_main(
                api,
                request_rx,
                response_tx,
                egui::Context::default(),
                worker_cancel,
            );
        });
        // Generation 1 was superseded when the pointer left the thumbnail.
        request_tx
            .send(PreviewRequest::Fetch {
                generation: 1,
                lcsc: "C25804".to_owned(),
            })
            .unwrap();
        assert!(response_rx
            .recv_timeout(Duration::from_millis(150))
            .is_err());
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        request_tx.send(PreviewRequest::Shutdown).unwrap();
        worker.join().unwrap();
    }

    #[test]
    fn no_image_fields_and_failed_download_are_reported_without_texture() {
        // Worker-facing failure path: image endpoint 404s after a valid detail.
        let (api, calls) = fake_api(true);
        let (request_tx, request_rx) = mpsc::channel();
        let (response_tx, response_rx) = mpsc::channel();
        let cancel = Arc::new(AtomicU64::new(3));
        let worker = thread::spawn(move || {
            preview_worker_main(
                api,
                request_rx,
                response_tx,
                egui::Context::default(),
                cancel,
            );
        });
        request_tx
            .send(PreviewRequest::Fetch {
                generation: 3,
                lcsc: "C25804".to_owned(),
            })
            .unwrap();
        match response_rx.recv_timeout(Duration::from_secs(3)).unwrap() {
            PreviewResponse::Failed {
                generation,
                message,
                ..
            } => {
                assert_eq!(generation, 3);
                assert_eq!(message, "该元件暂无可用实拍图");
            }
            PreviewResponse::Ready { .. } => panic!("missing image must not yield a texture"),
        }
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        request_tx.send(PreviewRequest::Shutdown).unwrap();
        worker.join().unwrap();

        let mut detail: ComponentDetail =
            lcsc_api_client::parse_detail_json(DETAIL_C25804).unwrap();
        detail.min_image = None;
        detail.big_image_access_id = None;
        assert!(!has_image(&detail));
        assert_eq!(
            friendly_api_error(&ApiError::Offline),
            "离线模式不加载网络图片"
        );
        assert_eq!(
            friendly_api_error(&ApiError::Transport("timeout".into())),
            "网络不可用或请求超时"
        );
    }

    #[test]
    fn controller_waits_for_dwell_shows_offline_notice_and_drops_on_leave() {
        let ctx = egui::Context::default();
        let mut preview = PreviewController::new(&ctx, true);
        preview.dwell = Duration::from_millis(30);
        preview.update(&ctx, Some(target("C14663", anchor())), false, None);
        assert!(preview.test_is_hovering());
        assert!(!preview.test_is_showing());
        thread::sleep(Duration::from_millis(45));
        preview.update(&ctx, Some(target("C14663", anchor())), false, None);
        assert_eq!(preview.test_stage(), "offline");
        assert!(preview.test_is_showing());
        // Render the offline card inside a real egui frame.
        let _ = ctx.run(Default::default(), |ctx| preview.show_popup(ctx));
        // A dialog blocking the workspace clears the preview immediately.
        preview.update(&ctx, Some(target("C14663", anchor())), true, None);
        assert!(!preview.test_is_hovering());
        assert!(!preview.test_is_showing());
        // Re-enter, settle, then leave: texture is gone right away.
        preview.update(&ctx, Some(target("C14663", anchor())), false, None);
        thread::sleep(Duration::from_millis(45));
        preview.update(&ctx, Some(target("C14663", anchor())), false, None);
        assert_eq!(preview.test_stage(), "offline");
        preview.update(&ctx, None, false, None);
        assert!(!preview.test_is_hovering());
        assert!(!preview.test_is_showing());
        assert!(!preview.test_has_texture());
    }

    #[test]
    fn stale_response_is_never_uploaded_and_ready_texture_is_dropped_on_leave() {
        let ctx = egui::Context::default();
        let (request_tx, _request_rx) = mpsc::channel();
        let (response_tx, response_rx) = mpsc::channel();
        let mut preview = PreviewController {
            request_tx: Some(request_tx),
            response_rx,
            cancel: Arc::new(AtomicU64::new(5)),
            generation: 5,
            offline: false,
            dwell: Duration::from_millis(10),
            hover: None,
            shown: None,
        };
        preview.update(&ctx, Some(target("C14663", anchor())), false, None);
        thread::sleep(Duration::from_millis(20));
        preview.update(&ctx, Some(target("C14663", anchor())), false, None);
        assert_eq!(preview.test_stage(), "pending");
        // The pointer leaves: generation advances and no texture exists.
        preview.update(&ctx, None, false, None);
        assert!(!preview.test_is_showing());
        // A response for the abandoned request arrives later; it must not
        // create a texture or resurrect the popup.
        let image = decode_live_image(PHOTO_C25804, TEXTURE_MAX_SIDE).unwrap();
        response_tx
            .send(PreviewResponse::Ready {
                generation: 5,
                lcsc: "C14663".to_owned(),
                image,
                source: "test".to_owned(),
            })
            .unwrap();
        preview.poll(&ctx);
        assert!(!preview.test_is_showing());
        assert!(!preview.test_has_texture());

        // Now a valid current generation: Pending -> Ready creates a texture,
        // and leaving drops it immediately.
        preview.update(&ctx, Some(target("C14663", anchor())), false, None);
        thread::sleep(Duration::from_millis(20));
        preview.update(&ctx, Some(target("C14663", anchor())), false, None);
        assert_eq!(preview.test_stage(), "pending");
        let generation = preview.generation;
        let image = decode_live_image(PHOTO_C25804, TEXTURE_MAX_SIDE).unwrap();
        let _ = ctx.run(Default::default(), |_ctx| {});
        response_tx
            .send(PreviewResponse::Ready {
                generation,
                lcsc: "C14663".to_owned(),
                image,
                source: "test".to_owned(),
            })
            .unwrap();
        preview.poll(&ctx);
        assert!(preview.test_has_texture());
        assert_eq!(preview.test_stage(), "ready");
        let _ = ctx.run(Default::default(), |ctx| preview.show_popup(ctx));
        preview.update(&ctx, None, false, None);
        assert!(!preview.test_is_showing());
        assert!(!preview.test_has_texture());
    }

    #[test]
    fn cached_inline_photo_enlarges_immediately_and_upgrades_in_background() {
        let ctx = egui::Context::default();
        let inline = ctx.load_texture(
            "inline-test",
            ColorImage::new([2, 2], Color32::from_rgb(10, 20, 30)),
            TextureOptions::LINEAR,
        );
        let (request_tx, _request_rx) = mpsc::channel();
        let (response_tx, response_rx) = mpsc::channel();
        let mut preview = PreviewController {
            request_tx: Some(request_tx),
            response_rx,
            cancel: Arc::new(AtomicU64::new(5)),
            generation: 5,
            offline: false,
            dwell: Duration::from_millis(10),
            hover: None,
            shown: None,
        };
        preview.update(&ctx, Some(target("C14663", anchor())), false, Some(&inline));
        thread::sleep(Duration::from_millis(20));
        preview.update(&ctx, Some(target("C14663", anchor())), false, Some(&inline));
        // No waiting for the network: the session thumbnail is shown right
        // at the dwell deadline.
        assert_eq!(preview.test_stage(), "inline");
        assert!(preview.test_is_showing());
        assert!(!preview.test_has_texture());
        let generation = preview.generation;
        let _ = ctx.run(Default::default(), |ctx| preview.show_popup(ctx));

        // A failed high-resolution upgrade must not replace the usable photo.
        response_tx
            .send(PreviewResponse::Failed {
                generation,
                lcsc: "C14663".to_owned(),
                message: "network".to_owned(),
            })
            .unwrap();
        preview.poll(&ctx);
        assert_eq!(preview.test_stage(), "inline");
        assert!(preview.test_is_showing());

        // A successful upgrade swaps in the high-resolution texture.
        let image = decode_live_image(PHOTO_C25804, TEXTURE_MAX_SIDE).unwrap();
        response_tx
            .send(PreviewResponse::Ready {
                generation,
                lcsc: "C14663".to_owned(),
                image,
                source: "test".to_owned(),
            })
            .unwrap();
        preview.poll(&ctx);
        assert_eq!(preview.test_stage(), "ready");
        assert!(preview.test_has_texture());
        let _ = ctx.run(Default::default(), |ctx| preview.show_popup(ctx));
        preview.update(&ctx, None, false, None);
        assert!(!preview.test_is_showing());
        assert!(!preview.test_has_texture());
    }
}
