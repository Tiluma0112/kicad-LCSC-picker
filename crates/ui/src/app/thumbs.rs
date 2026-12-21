//! Session-only inline product thumbnails for the "实物图片" row mode.
//!
//! Visible rows are fetched by a small pool of background workers (detail +
//! photo, decoded to at most 128 px). Loaded textures live **only in memory
//! for this session** and are bounded by a small LRU; nothing is written to
//! disk. Hover enlargement is handled separately by `preview.rs` and still
//! performs its own live, uncached fetch.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;

use eframe::egui::{self, TextureHandle, TextureOptions};
use lcsc_api_client::{ApiClient, ReqwestTransport};

use super::preview::{fetch_live_image, FetchOutcome};
use super::ui_trace;

const WORKERS: usize = 4;
const MAX_SESSION_THUMBS: usize = 512;
const THUMBNAIL_MAX_SIDE: u32 = 128;
const NETWORK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);
const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;

enum ThumbRequest {
    Fetch { code: String, generation: u64 },
    Shutdown,
}

enum ThumbResponse {
    Ready {
        code: String,
        generation: u64,
        image: egui::ColorImage,
    },
    Failed {
        code: String,
        generation: u64,
        message: String,
    },
}

enum ThumbState {
    Pending,
    Ready(TextureHandle),
    Failed,
}

struct ThumbEntry {
    state: ThumbState,
    last_used: u64,
}

pub(super) struct ThumbnailController {
    senders: Vec<Sender<ThumbRequest>>,
    response_rx: Receiver<ThumbResponse>,
    cache: HashMap<String, ThumbEntry>,
    clock: u64,
    next_worker: usize,
    offline: bool,
    cancel: Arc<AtomicU64>,
}

impl ThumbnailController {
    pub(super) fn new(ctx: &egui::Context, offline: bool) -> Self {
        let (response_tx, response_rx) = mpsc::channel();
        let cancel = Arc::new(AtomicU64::new(1));
        let mut senders = Vec::new();
        if !offline {
            for index in 0..WORKERS {
                let Ok(transport) = ReqwestTransport::new(NETWORK_TIMEOUT, MAX_IMAGE_BYTES) else {
                    continue;
                };
                let api = ApiClient::new(transport);
                let (request_tx, request_rx) = mpsc::channel();
                let worker_ctx = ctx.clone();
                let worker_tx = response_tx.clone();
                let worker_cancel = cancel.clone();
                let spawned = thread::Builder::new()
                    .name(format!("lcsc-picker-thumb-{index}"))
                    .spawn(move || {
                        thumbnail_worker_main(
                            api,
                            request_rx,
                            worker_tx,
                            worker_ctx,
                            worker_cancel,
                        );
                    });
                if spawned.is_ok() {
                    senders.push(request_tx);
                }
            }
        }
        Self {
            senders,
            response_rx,
            cache: HashMap::new(),
            clock: 0,
            next_worker: 0,
            offline,
            cancel,
        }
    }

    /// Receive decoded thumbnails from workers without blocking the UI.
    /// Images upload to one small GPU texture each and remain only in this
    /// session's bounded in-memory cache.
    pub(super) fn poll(&mut self, ctx: &egui::Context) {
        while let Ok(response) = self.response_rx.try_recv() {
            match response {
                ThumbResponse::Ready {
                    code,
                    generation,
                    image,
                } => {
                    if generation != self.cancel.load(Ordering::Relaxed) {
                        continue;
                    }
                    let Some(entry) = self.cache.get_mut(&code) else {
                        continue;
                    };
                    let size = image.size;
                    let texture = ctx.load_texture(
                        format!("part-thumb-{code}"),
                        image,
                        TextureOptions::LINEAR,
                    );
                    self.clock += 1;
                    entry.state = ThumbState::Ready(texture);
                    entry.last_used = self.clock;
                    ui_trace(format!("thumb ready code={code} {}x{}", size[0], size[1]));
                    self.evict_overflow();
                }
                ThumbResponse::Failed {
                    code,
                    generation,
                    message,
                } => {
                    if generation != self.cancel.load(Ordering::Relaxed) {
                        continue;
                    }
                    if let Some(entry) = self.cache.get_mut(&code) {
                        entry.state = ThumbState::Failed;
                        self.clock += 1;
                        entry.last_used = self.clock;
                        ui_trace(format!("thumb failed code={code}: {message}"));
                    }
                }
            }
        }
    }

    pub(super) fn texture(&self, code: &str) -> Option<&TextureHandle> {
        match self.cache.get(code) {
            Some(ThumbEntry {
                state: ThumbState::Ready(texture),
                ..
            }) => Some(texture),
            _ => None,
        }
    }

    /// Request thumbnails for rows that are currently on screen and mark
    /// already-cached ones as recently used. Only used in "实物图片" mode.
    pub(super) fn ensure_visible(&mut self, visible: &[String]) {
        if self.offline || self.senders.is_empty() {
            return;
        }
        let generation = self.cancel.load(Ordering::Relaxed);
        for code in visible {
            if let Some(entry) = self.cache.get_mut(code) {
                self.clock += 1;
                entry.last_used = self.clock;
                continue;
            }
            self.clock += 1;
            self.cache.insert(
                code.clone(),
                ThumbEntry {
                    state: ThumbState::Pending,
                    last_used: self.clock,
                },
            );
            // Inline requests are one-shot per code per session; a failed
            // transfer stays failed instead of being hammered every frame.
            let request = ThumbRequest::Fetch {
                code: code.clone(),
                generation,
            };
            let index = self.next_worker % self.senders.len();
            self.next_worker = self.next_worker.wrapping_add(1);
            if self.senders[index].send(request).is_err() {
                if let Some(entry) = self.cache.get_mut(code) {
                    entry.state = ThumbState::Failed;
                }
            } else {
                ui_trace(format!("thumb request code={code}"));
            }
        }
        self.evict_overflow();
    }

    fn evict_overflow(&mut self) {
        while self.cache.len() > MAX_SESSION_THUMBS {
            let victim = self
                .cache
                .iter()
                .filter_map(|(code, entry)| {
                    matches!(entry.state, ThumbState::Ready(_))
                        .then_some((code.clone(), entry.last_used))
                })
                .min_by_key(|(_, used)| *used)
                .map(|(code, _)| code);
            let Some(victim) = victim else {
                break;
            };
            if self.cache.remove(&victim).is_some() {
                ui_trace(format!("thumb evicted code={victim}"));
            }
        }
    }

    #[cfg(test)]
    pub(super) fn test_state(&self, code: &str) -> &'static str {
        match self.cache.get(code).map(|entry| &entry.state) {
            Some(ThumbState::Pending) => "pending",
            Some(ThumbState::Ready(_)) => "ready",
            Some(ThumbState::Failed) => "failed",
            None => "missing",
        }
    }
}

impl Drop for ThumbnailController {
    fn drop(&mut self) {
        self.cancel.fetch_add(1, Ordering::Relaxed);
        for sender in &self.senders {
            let _ = sender.send(ThumbRequest::Shutdown);
        }
        // Dropping the cache releases all session textures immediately.
        self.cache.clear();
    }
}

fn thumbnail_worker_main<T: lcsc_api_client::HttpTransport + 'static>(
    api: ApiClient<T>,
    request_rx: Receiver<ThumbRequest>,
    response_tx: Sender<ThumbResponse>,
    ctx: egui::Context,
    cancel: Arc<AtomicU64>,
) {
    loop {
        let (code, generation) = match request_rx.recv() {
            Ok(ThumbRequest::Fetch { code, generation }) => (code, generation),
            Ok(ThumbRequest::Shutdown) | Err(_) => break,
        };
        if cancel.load(Ordering::Relaxed) != generation {
            continue;
        }
        let response = match fetch_live_image(&api, &code, &cancel, generation, THUMBNAIL_MAX_SIDE)
        {
            FetchOutcome::Stale => continue,
            FetchOutcome::Ready { image, .. } => ThumbResponse::Ready {
                code,
                generation,
                image,
            },
            FetchOutcome::Failed(message) => ThumbResponse::Failed {
                code,
                generation,
                message,
            },
        };
        if cancel.load(Ordering::Relaxed) != generation {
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
    use lcsc_api_client::{ApiError, HttpRequest, HttpResponse, HttpTransport};

    const DETAIL_C25804: &[u8] =
        include_bytes!("../../../../tests/fixtures/catalog/detail-C25804.json");
    const PHOTO_C25804: &[u8] =
        include_bytes!("../../../../tests/fixtures/images/C25804-front.jpg");
    const BIG_ID: &str = "8821087581136486400";

    struct FakeTransport;

    impl HttpTransport for FakeTransport {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, ApiError> {
            let body = if request.url.contains("getComponentDetail") {
                DETAIL_C25804.to_vec()
            } else if request.url.ends_with(BIG_ID) {
                PHOTO_C25804.to_vec()
            } else {
                Vec::new()
            };
            Ok(HttpResponse {
                status: if body.is_empty() { 404 } else { 200 },
                headers: vec![],
                body,
            })
        }
    }

    #[test]
    fn thumbnail_worker_decodes_small_session_texture() {
        let (request_tx, request_rx) = mpsc::channel();
        let (response_tx, response_rx) = mpsc::channel();
        let cancel = Arc::new(AtomicU64::new(1));
        let worker_cancel = cancel.clone();
        let worker = thread::spawn(move || {
            thumbnail_worker_main(
                ApiClient::new(FakeTransport),
                request_rx,
                response_tx,
                egui::Context::default(),
                worker_cancel,
            );
        });
        request_tx
            .send(ThumbRequest::Fetch {
                code: "C25804".to_owned(),
                generation: 1,
            })
            .unwrap();
        match response_rx
            .recv_timeout(std::time::Duration::from_secs(3))
            .unwrap()
        {
            ThumbResponse::Ready {
                code,
                generation,
                image,
            } => {
                assert_eq!(code, "C25804");
                assert_eq!(generation, 1);
                assert!(image.size[0] <= THUMBNAIL_MAX_SIDE as usize);
                assert!(image.size[1] <= THUMBNAIL_MAX_SIDE as usize);
                assert!(image.size[0] >= 64 && image.size[1] >= 64);
            }
            ThumbResponse::Failed { message, .. } => panic!("unexpected failure: {message}"),
        }
        request_tx.send(ThumbRequest::Shutdown).unwrap();
        worker.join().unwrap();
    }

    #[test]
    fn offline_controller_never_queues_requests_and_starts_empty() {
        let mut controller = ThumbnailController::new(&egui::Context::default(), true);
        controller.ensure_visible(&["C25804".to_owned()]);
        assert_eq!(controller.test_state("C25804"), "missing");
        assert!(controller.texture("C25804").is_none());
    }
}
