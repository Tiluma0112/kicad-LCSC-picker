use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use eframe::egui::{self, Align, Align2, Color32, FontId, Layout, RichText, Stroke, Vec2};
use lcsc_catalog::{CatalogDb, CategoryCount, SearchQuery, SearchResult, SortBy};
use lcsc_domain::{CatalogPart, LibraryType, PriceBreak};

use crate::category_zh::translate_second;
use crate::Args;

mod theme;
use theme::Palette;

const DEFAULT_FACET_WIDTHS: [f32; 4] = [0.32, 0.26, 0.22, 0.20];
const ROW_HEIGHT: f32 = 62.0;
const MIN_ROW_HEIGHT: f32 = 52.0;
const MAX_ROW_HEIGHT: f32 = 112.0;

mod inspector;
mod placement;
mod session;
mod shortcut;
use session::ViewState;
mod preview;
mod thumbs;
mod widgets;
use widgets::*;

const CATEGORY_ORDER: &[(&str, &str)] = &[
    ("Capacitors", "电容"),
    ("Resistors", "电阻"),
    ("Connectors", "连接器"),
    ("Diodes", "二极管"),
    ("Power Management (PMIC)", "电源管理"),
    ("Optoelectronics", "光电器件"),
    ("Inductors, Coils, Chokes", "电感/线圈/变压器"),
    ("Development Boards & Tools", "开发板/开发工具"),
    ("Memory", "存储器"),
    ("Sensors", "传感器"),
    ("Relays", "继电器"),
    ("Power Modules", "功能模块/电源模块"),
    ("IoT/Communication Modules", "物联网/通信模块"),
    ("Embedded Processors & Controllers", "单片机/微控制器"),
    ("Logic", "逻辑器件"),
    ("Clock/Timing", "时钟和定时"),
    ("Crystals, Oscillators, Resonators", "振荡器/谐振器"),
    ("Data Acquisition", "ADC/DAC/数据转换"),
    ("RF and Wireless", "射频芯片/天线"),
    ("Amplifiers/Comparators", "运算放大器/比较器"),
    ("Interface", "通信接口芯片"),
    ("LED Drivers", "数码管驱动/LED驱动"),
    ("Transistors/Thyristors", "三极管/MOS管/晶体管"),
    ("Audio Products / Vibration Motors", "音频器件/振动马达"),
    ("Circuit Protection", "TVS/保险丝/板级保护"),
    ("Switches", "按键/开关"),
    ("Tool Equipment", "电子工具/仪器/耗材"),
    ("other", "其他/未分类"),
    ("Others", "未分类"),
    ("Evaluation Boards", "方案验证板"),
    ("Motor Driver ICs", "电机驱动芯片"),
    ("Magnetic Sensors", "磁性传感器"),
    ("Optoisolators", "光耦/隔离器"),
    ("Signal Isolation Devices", "信号隔离器件"),
    ("Silicon Carbide (SiC) Devices", "碳化硅器件"),
    ("Gallium Nitride (GaN) Devices", "氮化镓器件"),
    ("Terminal", "接线端子"),
    ("Filters", "滤波器"),
    ("Hardware Fasteners", "紧固件/五金"),
    ("Wires and cables", "线材/线缆"),
    ("Displays", "显示器件"),
    ("Industrial control electrical", "工业控制电气"),
    ("Educational Kits", "开发教学套件"),
    ("Instrumentation and meters", "仪器仪表"),
    ("Office Daily Use", "办公日用"),
    ("Consumables and auxiliary materials", "耗材/辅料"),
    ("Building materials / Building hardware", "建材/五金"),
    ("Industrial reagents/lubrication/rust removal", "工业试剂"),
    ("Lathes and accessories", "机床及附件"),
    ("old batch", "旧批次"),
];
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum UiSort {
    Relevance,
    StockDesc,
    PriceAsc,
    PriceDesc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeMode {
    fn to_egui(self) -> egui::ThemePreference {
        match self {
            Self::System => egui::ThemePreference::System,
            Self::Light => egui::ThemePreference::Light,
            Self::Dark => egui::ThemePreference::Dark,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum ThumbnailMode {
    #[default]
    Simple,
    Photo,
}

impl ThumbnailMode {
    fn is_photo(self) -> bool {
        matches!(self, Self::Photo)
    }
}

/// Per-frame row geometry. When adaptive fonts are enabled, fonts, column
/// widths, buttons and the thumbnail all follow the chosen row height; when
/// disabled, only vertical padding and the thumbnail slot follow it, leaving
/// the baseline typography and columns unchanged.
#[derive(Debug, Clone, Copy)]
struct RowLayout {
    row_height: f32,
    vpad: f32,
    font_scale: f32,
    col_scale: f32,
    thumb_side: f32,
    photo: bool,
}

impl RowLayout {
    fn new(row_height: f32, adaptive_font: bool, photo: bool) -> Self {
        let row_height = if row_height.is_finite() {
            row_height.clamp(MIN_ROW_HEIGHT, MAX_ROW_HEIGHT)
        } else {
            ROW_HEIGHT
        };
        let vpad = (row_height * 0.129).clamp(4.0, 12.0);
        let inner = (row_height - 2.0 * vpad).max(1.0);
        let font_scale = if adaptive_font {
            (inner / 46.0).clamp(0.80, 1.55)
        } else {
            1.0
        };
        let col_scale = if adaptive_font {
            font_scale.clamp(0.85, 1.35)
        } else {
            1.0
        };
        let thumb_side = (row_height - 20.0).clamp(28.0, 88.0).min(inner);
        Self {
            row_height,
            vpad,
            font_scale,
            col_scale,
            thumb_side,
            photo,
        }
    }

    fn line_size(self) -> f32 {
        13.0 * self.font_scale
    }
}

impl UiSort {
    fn to_catalog(self) -> SortBy {
        match self {
            Self::Relevance => SortBy::Relevance,
            Self::StockDesc => SortBy::StockDesc,
            Self::PriceAsc => SortBy::PriceAsc,
            Self::PriceDesc => SortBy::PriceDesc,
        }
    }
}

#[derive(Debug, Clone)]
struct CategoryNode {
    raw: String,
    label: String,
    count: u64,
    children: Vec<(String, u64)>,
}

#[derive(Debug, Clone, Default)]
struct FacetOptions {
    brands: Vec<String>,
    packages: Vec<String>,
    capacitances: Vec<String>,
    tolerances: Vec<String>,
}

#[derive(Default)]
struct RowActions {
    selected: bool,
    place: bool,
    open_url: Option<String>,
    copied: Option<String>,
    /// Screen-space rect of the thumbnail under the pointer, if visible and
    /// hovered. Used only to drive the live, uncached image preview.
    thumb_hover: Option<egui::Rect>,
}

#[derive(Debug)]
enum WorkerRequest {
    Search {
        request_id: u64,
        query: SearchQuery,
        facet_query: SearchQuery,
    },
    Shutdown,
}

enum WorkerResponse {
    Opened {
        counts: Vec<CategoryCount>,
        interrupt: Box<dyn Fn() + Send>,
    },
    OpenFailed {
        message: String,
    },
    SearchCompleted {
        request_id: u64,
        result: SearchResult,
        facets: FacetOptions,
    },
    SearchFailed {
        request_id: u64,
        message: String,
    },
}

#[derive(serde::Deserialize)]
struct NativeChoice {
    mpn: String,
    symbol: String,
    footprint: String,
    value: String,
}

#[derive(serde::Deserialize)]
struct KiCadTarget {
    #[serde(default)]
    pcb_count: Option<usize>,
    #[serde(default)]
    cursor: bool,
    target: String,
    parts: BTreeMap<String, NativeChoice>,
}

impl KiCadTarget {
    fn choice(&self, part: &CatalogPart) -> Option<&NativeChoice> {
        self.parts
            .get(&part.lcsc)
            .filter(|p| part.mpn == p.mpn && part.package == "0603")
    }
}

fn send_placement(
    mut pipe: impl Write,
    part: &CatalogPart,
    [x, y]: [f64; 2],
) -> std::io::Result<()> {
    let request = serde_json::json!({"part":part, "x":x, "y":y});
    writeln!(pipe, "LCSC11 {request}")?;
    pipe.flush()
}

pub struct PickerApp {
    catalog_error: Option<String>,
    catalog_loading: bool,
    catalog_ready: bool,
    request_tx: Sender<WorkerRequest>,
    response_rx: Receiver<WorkerResponse>,
    next_request_id: u64,
    active_request_id: Option<u64>,
    loading: bool,
    initial_category: Option<String>,
    offline: bool,
    data_dir: PathBuf,
    data_dir_label: String,
    view: ViewState,
    session_dir: PathBuf,
    restoring: bool,
    restore_tree: bool,
    restore_facets: bool,
    reset_scroll: bool,
    last_query: Option<(SearchQuery, SearchQuery)>,
    interrupt: Option<Box<dyn Fn() + Send>>,
    busy_since: std::time::Instant,
    categories: Vec<CategoryNode>,
    facet_options: FacetOptions,
    page_input: String,
    result: Option<SearchResult>,
    last_error: Option<String>,
    status_message: String,
    info_dialog: Option<(String, String)>,
    place_dialog: Option<CatalogPart>,
    kicad: Option<KiCadTarget>,
    placement_mm: [f64; 2],
    pending: Option<placement::Pending>,
    preview: preview::PreviewController,
    thumbs: thumbs::ThumbnailController,
    inspector: inspector::InspectorController,
    inspector_part: Option<CatalogPart>,
    settings_open: bool,
    shortcut: Option<shortcut::Shortcut>,
    picker_focused: bool,
    settings_anchor: Option<egui::Rect>,
    applied_decorations: Option<bool>,
}

impl PickerApp {
    pub fn new(cc: &eframe::CreationContext<'_>, args: Args) -> Self {
        theme::install(&cc.egui_ctx);
        let data_dir = args.data_dir.clone().unwrap_or_else(default_data_dir);
        let catalog_path = args
            .catalog
            .clone()
            .unwrap_or_else(|| data_dir.join("catalog.db"));
        let (request_tx, request_rx) = mpsc::channel();
        let (response_tx, response_rx) = mpsc::channel();
        let worker_ctx = cc.egui_ctx.clone();
        let worker_path = catalog_path.clone();
        let session_dir = session::session_dir(&data_dir, &catalog_path);
        let saved = if args.category.is_none() && args.keyword.is_none() {
            ViewState::load(&session_dir)
        } else {
            None
        };
        let restoring = saved.is_some();
        let view = saved.unwrap_or_else(|| ViewState::fresh(&args));
        cc.egui_ctx.set_theme(view.theme_mode.to_egui());
        let cache_dir = session_dir.clone();
        let error = thread::Builder::new()
            .name("lcsc-picker-worker".to_owned())
            .spawn(move || {
                worker_main(
                    worker_path,
                    Some(cache_dir),
                    request_rx,
                    response_tx,
                    worker_ctx,
                )
            })
            .err()
            .map(|error| format!("无法启动后台目录工作线程：{error}"));
        let preview = preview::PreviewController::new(&cc.egui_ctx, args.offline);
        let thumbs = thumbs::ThumbnailController::new(&cc.egui_ctx, args.offline);
        let inspector = inspector::InspectorController::new(&cc.egui_ctx);
        Self {
            catalog_loading: error.is_none(),
            catalog_error: error,
            catalog_ready: false,
            request_tx,
            response_rx,
            next_request_id: 1,
            active_request_id: None,
            loading: false,
            initial_category: args.category.clone(),
            offline: args.offline,
            data_dir: data_dir.clone(),
            data_dir_label: catalog_path.display().to_string(),
            view,
            session_dir,
            restoring,
            restore_tree: restoring,
            restore_facets: restoring,
            reset_scroll: false,
            last_query: None,
            interrupt: None,
            busy_since: std::time::Instant::now(),
            categories: Vec::new(),
            facet_options: FacetOptions::default(),
            page_input: "1".to_owned(),
            result: None,
            last_error: None,
            status_message: String::new(),
            info_dialog: None,
            place_dialog: None,
            kicad: std::env::var("LCSC_PICKER_KICAD11")
                .ok()
                .and_then(|json| serde_json::from_str(&json).ok()),
            placement_mm: [100., 100.],
            pending: None,
            preview,
            thumbs,
            inspector,
            inspector_part: None,
            settings_open: false,
            shortcut: shortcut::Shortcut::load(),
            picker_focused: false,
            settings_anchor: None,
            applied_decorations: None,
        }
    }

    fn build_query(&self, include_facets: bool, offset: usize, limit: usize) -> SearchQuery {
        let mut keyword_parts = Vec::new();
        if let Some(keyword) = &self.view.applied_keyword {
            if !keyword.trim().is_empty() {
                keyword_parts.push(keyword.trim().to_owned());
            }
        }
        if include_facets {
            keyword_parts.extend(self.view.applied_capacitances.iter().cloned());
            keyword_parts.extend(self.view.applied_tolerances.iter().cloned());
        }
        SearchQuery {
            keyword: if keyword_parts.is_empty() {
                None
            } else {
                Some(keyword_parts.join(" "))
            },
            first_category: self.view.selected_first.clone(),
            second_category: self.view.selected_second.clone(),
            package: None,
            packages: if include_facets {
                self.view.applied_packages.iter().cloned().collect()
            } else {
                Vec::new()
            },
            manufacturers: if include_facets {
                self.view.applied_brands.iter().cloned().collect()
            } else {
                Vec::new()
            },
            library_types: self.view.applied_library.into_iter().collect(),
            in_stock_only: self.view.applied_in_stock,
            min_price: self.view.applied_min,
            max_price: self.view.applied_max,
            sort: self.view.sort.to_catalog(),
            limit,
            offset,
        }
    }

    /// Non-blocking drain of completed background work.  This is the only
    /// place the UI thread receives catalog/query data; it never touches the
    /// SQLite connection or performs a search itself.
    fn poll_worker(&mut self) {
        while let Ok(message) = self.response_rx.try_recv() {
            match message {
                WorkerResponse::Opened { counts, interrupt } => {
                    self.interrupt = Some(interrupt);
                    ui_trace(format!("UI received Opened categories={}", counts.len()));
                    self.catalog_loading = false;
                    self.catalog_ready = true;
                    self.catalog_error = None;
                    self.categories = build_categories(counts);
                    self.initialize_view_after_open();
                }
                WorkerResponse::OpenFailed { message } => {
                    ui_trace(format!("UI received OpenFailed: {message}"));
                    self.catalog_loading = false;
                    self.catalog_ready = false;
                    self.catalog_error = Some(message.clone());
                    self.last_error = Some(message);
                    self.status_message = "目录库不可用".to_owned();
                }
                WorkerResponse::SearchCompleted {
                    request_id,
                    result,
                    facets,
                } => {
                    ui_trace(format!(
                        "UI received SearchCompleted id={request_id} total={} rows={}",
                        result.total,
                        result.rows.len()
                    ));
                    if self.active_request_id != Some(request_id) {
                        continue; // 丢弃已被新请求取代的结果
                    }
                    self.active_request_id = None;
                    self.loading = false;
                    self.last_error = None;
                    if self.view.page > 0
                        && result.total > 0
                        && self.view.page * self.view.page_size >= result.total
                    {
                        let last_page = (result.total.saturating_sub(1)) / self.view.page_size;
                        self.view.page = last_page;
                        self.page_input = (last_page + 1).to_string();
                        self.schedule_search();
                        continue;
                    }
                    self.page_input = (self.view.page + 1).to_string();
                    if result.total == 0 {
                        self.view.page = 0;
                        self.page_input = "1".into();
                    }
                    self.reset_scroll = self.result.as_ref() != Some(&result) || self.restoring;
                    if !self.restoring {
                        self.view.results_y = 0.0;
                    }
                    self.restoring = false;
                    self.result = Some(result);
                    self.facet_options = self.merge_selected_facets(facets);
                    self.status_message.clear();
                }
                WorkerResponse::SearchFailed {
                    request_id,
                    message,
                } => {
                    ui_trace(format!(
                        "UI received SearchFailed id={request_id}: {message}"
                    ));
                    if self.active_request_id != Some(request_id) {
                        continue;
                    }
                    self.active_request_id = None;
                    self.last_query = None;
                    self.loading = false;
                    self.result = None;
                    self.last_error = Some(format!("查询失败：{message}"));
                }
            }
        }
    }

    fn initialize_view_after_open(&mut self) {
        if self.restoring {
            let valid = self.view.selected_first.as_ref().is_none_or(|first| {
                self.categories.iter().any(|node| {
                    &node.raw == first
                        && self
                            .view
                            .selected_second
                            .as_ref()
                            .is_none_or(|s| node.children.iter().any(|(name, _)| name == s))
                })
            });
            if valid {
                self.schedule_search();
                return;
            }
            self.restoring = false;
            self.view.selected_first = None;
            self.view.selected_second = None;
            self.view.page = 0;
            self.view.results_y = 0.0;
        }
        if self.view.search_input.trim().chars().count() >= 2 {
            self.view.applied_keyword = Some(self.view.search_input.trim().to_owned());
            self.view.selected_first = None;
            self.view.selected_second = None;
        } else if let Some(category) = self.initial_category.clone() {
            if self.categories.iter().any(|node| node.raw == category) {
                self.view.selected_first = Some(category);
            }
        }
        if self.view.selected_first.is_none() && self.view.applied_keyword.is_none() {
            self.view.selected_first =
                if self.categories.iter().any(|node| node.raw == "Capacitors") {
                    Some("Capacitors".to_owned())
                } else {
                    self.categories.first().map(|node| node.raw.clone())
                };
        }
        self.schedule_search();
    }

    /// Merge currently selected facet values into options returned by the
    /// worker so a selected checkbox never disappears after narrowing results.
    fn merge_selected_facets(&self, mut facets: FacetOptions) -> FacetOptions {
        for value in self
            .view
            .draft_brands
            .iter()
            .chain(self.view.applied_brands.iter())
        {
            if !facets.brands.contains(value) {
                facets.brands.push(value.clone());
            }
        }
        for value in self
            .view
            .draft_packages
            .iter()
            .chain(self.view.applied_packages.iter())
        {
            if !facets.packages.contains(value) {
                facets.packages.push(value.clone());
            }
        }
        for value in self
            .view
            .draft_capacitances
            .iter()
            .chain(self.view.applied_capacitances.iter())
        {
            if !facets.capacitances.contains(value) {
                facets.capacitances.push(value.clone());
            }
        }
        for value in self
            .view
            .draft_tolerances
            .iter()
            .chain(self.view.applied_tolerances.iter())
        {
            if !facets.tolerances.contains(value) {
                facets.tolerances.push(value.clone());
            }
        }
        facets
    }

    fn schedule_search(&mut self) {
        self.last_error = None;
        if !self.catalog_ready {
            return;
        }
        let query = self.build_query(
            true,
            self.view.page * self.view.page_size,
            self.view.page_size,
        );
        let mut facet_query = self.build_query(false, 0, 500);
        facet_query.sort = SortBy::StockDesc;
        self.page_input = (self.view.page + 1).to_string();
        if self
            .last_query
            .as_ref()
            .is_some_and(|(q, f)| q == &query && f == &facet_query)
        {
            return;
        }
        // Interrupt before publishing the replacement so we never cancel the new query.
        if self.loading {
            if let Some(interrupt) = &self.interrupt {
                interrupt();
            }
        } else {
            self.busy_since = std::time::Instant::now();
        }
        self.status_message.clear();
        self.last_query = Some((query.clone(), facet_query.clone()));
        let request_id = self.next_request_id;
        self.next_request_id = self.next_request_id.saturating_add(1);
        match self.request_tx.send(WorkerRequest::Search {
            request_id,
            query,
            facet_query,
        }) {
            Ok(()) => {
                self.active_request_id = Some(request_id);
                self.loading = true;
            }
            Err(error) => {
                self.last_query = None;
                self.active_request_id = None;
                self.loading = false;
                self.last_error = Some(format!("后台工作线程已退出：{error}"));
            }
        }
    }

    fn do_search(&mut self) {
        let trimmed = self.view.search_input.trim().to_owned();
        if !trimmed.is_empty() && trimmed.chars().count() < 2 {
            self.last_error = Some("搜索至少需要 2 个字符".to_owned());
            self.info_dialog = Some((
                "搜索提示".to_owned(),
                "全局搜索至少需要输入 2 个字符。\n可输入 LCSC 编号、型号、品牌、封装或描述关键词。"
                    .to_owned(),
            ));
            return;
        }
        self.view.applied_keyword = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        };
        if self.view.applied_keyword.is_some() {
            self.view.selected_first = None;
            self.view.selected_second = None;
        }
        self.view.page = 0;
        self.schedule_search();
    }

    fn select_category(&mut self, first: String, second: Option<String>) {
        self.view.selected_first = Some(first);
        self.view.selected_second = second;
        self.view.applied_keyword = None;
        self.view.search_input.clear();
        self.clear_filters();
    }

    fn selected_label(&self) -> String {
        match (&self.view.selected_first, &self.view.selected_second) {
            (Some(first), Some(second)) => {
                format!("{} / {}", category_label(first), translate_second(second))
            }
            (Some(first), None) => category_label(first).to_owned(),
            _ => "全部".to_owned(),
        }
    }

    fn apply_filters(&mut self) {
        let parse_price = |raw: &str| -> Result<Option<f64>, String> {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            let value: f64 = trimmed
                .parse()
                .map_err(|_| format!("价格不是有效数字：{trimmed}"))?;
            if !value.is_finite() || value < 0.0 {
                return Err(format!("价格必须是非负有限数值：{trimmed}"));
            }
            Ok(Some(value))
        };
        let min = match parse_price(&self.view.draft_min) {
            Ok(value) => value,
            Err(message) => {
                self.last_error = Some(message.clone());
                self.info_dialog = Some(("价格区间无效".to_owned(), message));
                return;
            }
        };
        let max = match parse_price(&self.view.draft_max) {
            Ok(value) => value,
            Err(message) => {
                self.last_error = Some(message.clone());
                self.info_dialog = Some(("价格区间无效".to_owned(), message));
                return;
            }
        };
        if let (Some(min), Some(max)) = (min, max) {
            if min > max {
                let message = format!("最低价 ¥{min} 不能大于最高价 ¥{max}");
                self.last_error = Some(message.clone());
                self.info_dialog = Some(("价格区间无效".to_owned(), message));
                return;
            }
        }
        self.view.applied_min = min;
        self.view.applied_max = max;
        self.view.applied_in_stock = self.view.draft_in_stock;
        self.view.applied_library = self.view.draft_library;
        self.view.applied_brands = self.view.draft_brands.clone();
        self.view.applied_packages = self.view.draft_packages.clone();
        self.view.applied_capacitances = self.view.draft_capacitances.clone();
        self.view.applied_tolerances = self.view.draft_tolerances.clone();
        self.view.page = 0;
        self.schedule_search();
    }

    fn clear_filters(&mut self) {
        self.view.draft_brands.clear();
        self.view.draft_packages.clear();
        self.view.draft_capacitances.clear();
        self.view.draft_tolerances.clear();
        self.view.applied_brands.clear();
        self.view.applied_packages.clear();
        self.view.applied_capacitances.clear();
        self.view.applied_tolerances.clear();
        self.view.draft_min.clear();
        self.view.draft_max.clear();
        self.view.applied_min = None;
        self.view.applied_max = None;
        self.view.draft_in_stock = false;
        self.view.applied_in_stock = false;
        self.view.draft_library = None;
        self.view.applied_library = None;
        for filter in &mut self.view.facet_filters {
            filter.clear();
        }
        self.view.page = 0;
        self.schedule_search();
    }

    fn cycle_price_sort(&mut self) {
        self.view.sort = match self.view.sort {
            UiSort::PriceAsc => UiSort::PriceDesc,
            UiSort::PriceDesc => UiSort::Relevance,
            _ => UiSort::PriceAsc,
        };
        self.view.page = 0;
        self.schedule_search();
    }

    fn cycle_stock_sort(&mut self) {
        self.view.sort = match self.view.sort {
            UiSort::StockDesc => UiSort::Relevance,
            _ => UiSort::StockDesc,
        };
        self.view.page = 0;
        self.schedule_search();
    }

    fn show_custom_titlebar(&mut self, ctx: &egui::Context) {
        let colors = Palette::from(&ctx.style().visuals);
        if !self.view.custom_titlebar {
            return;
        }
        let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        egui::TopBottomPanel::top("custom_titlebar")
            .exact_height(28.0)
            .frame(
                egui::Frame::NONE
                    .fill(colors.inset)
                    .stroke(Stroke::new(0.5, colors.divider)),
            )
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                let btn_w = 38.0;
                let drag_rect = rect.with_max_x((rect.right() - btn_w * 3.0).max(rect.left()));
                let drag = ui.interact(
                    drag_rect,
                    ui.make_persistent_id("titlebar_drag"),
                    egui::Sense::click_and_drag(),
                );
                if drag.drag_started() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                if drag.double_clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
                }
                ui.painter().text(
                    egui::pos2(drag_rect.left() + 12.0, drag_rect.center().y),
                    Align2::LEFT_CENTER,
                    "LCSC Picker · KiCad 元件选择器",
                    FontId::proportional(11.5),
                    colors.text,
                );
                let mut x = rect.right() - btn_w;
                let close_rect = egui::Rect::from_min_size(
                    egui::pos2(x, rect.top()),
                    Vec2::new(btn_w, rect.height()),
                );
                let close_resp = ui.interact(
                    close_rect,
                    ui.make_persistent_id("tb_close"),
                    egui::Sense::click(),
                );
                if close_resp.hovered() {
                    ui.painter()
                        .rect_filled(close_rect, 0, Palette::CLOSE_HOVER);
                }
                ui.painter().text(
                    close_rect.center(),
                    Align2::CENTER_CENTER,
                    "×",
                    FontId::proportional(15.0),
                    if close_resp.hovered() {
                        Palette::ON_SOLID
                    } else {
                        colors.text
                    },
                );
                if close_resp.clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }

                x -= btn_w;
                let max_rect = egui::Rect::from_min_size(
                    egui::pos2(x, rect.top()),
                    Vec2::new(btn_w, rect.height()),
                );
                let max_resp = ui.interact(
                    max_rect,
                    ui.make_persistent_id("tb_max"),
                    egui::Sense::click(),
                );
                if max_resp.hovered() {
                    ui.painter().rect_filled(max_rect, 0, colors.hover);
                }
                ui.painter().text(
                    max_rect.center(),
                    Align2::CENTER_CENTER,
                    if is_max { "❐" } else { "□" },
                    FontId::proportional(11.5),
                    colors.muted,
                );
                if max_resp.clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
                }

                x -= btn_w;
                let min_rect = egui::Rect::from_min_size(
                    egui::pos2(x, rect.top()),
                    Vec2::new(btn_w, rect.height()),
                );
                let min_resp = ui.interact(
                    min_rect,
                    ui.make_persistent_id("tb_min"),
                    egui::Sense::click(),
                );
                if min_resp.hovered() {
                    ui.painter().rect_filled(min_rect, 0, colors.hover);
                }
                ui.painter().text(
                    min_rect.center(),
                    Align2::CENTER_CENTER,
                    "—",
                    FontId::proportional(12.0),
                    colors.muted,
                );
                if min_resp.clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                }
            });
    }

    fn show_header(&mut self, ctx: &egui::Context) {
        let colors = Palette::from(&ctx.style().visuals);
        egui::TopBottomPanel::top("header")
            .frame(
                egui::Frame::NONE
                    .fill(colors.surface)
                    .inner_margin(egui::Margin::symmetric(16, 10)),
            )
            .show(ctx, |ui| {
                let rect = strip(ui, 34.0);
                let logo = rect.left_center() + Vec2::new(14.0, 0.0);
                ui.painter().rect_filled(
                    egui::Rect::from_center_size(logo, Vec2::splat(28.0)),
                    7,
                    Palette::LOGO,
                );
                for x in [-5.0, 5.0] {
                    for y in [-5.0, 5.0] {
                        ui.painter().rect_filled(
                            egui::Rect::from_center_size(logo + Vec2::new(x, y), Vec2::splat(7.0)),
                            2,
                            if x == y {
                                Palette::ON_SOLID
                            } else {
                                Palette::LOGO_DETAIL
                            },
                        );
                    }
                }
                cell(ui, span(rect, 40.0, 150.0), Align::Min, |ui| {
                    ui.label(RichText::new("LCSC 元件选择器").size(17.0).strong());
                });
                let settings = cell(ui, span(rect, 196.0, 48.0), Align::Min, |ui| {
                    let open = self.settings_open;
                    ui.add_sized(
                        [48.0, 28.0],
                        egui::Button::new(RichText::new("设置").size(12.0).color(if open {
                            colors.accent
                        } else {
                            colors.text
                        }))
                        .fill(if open { colors.selected } else { colors.inset })
                        .stroke(Stroke::new(
                            1.0,
                            if open { colors.accent } else { colors.divider },
                        )),
                    )
                    .on_hover_text("缩略图显示、行高与字体自适应（实时预览）")
                });
                self.settings_anchor = Some(settings.rect);
                if settings.clicked() {
                    self.settings_open = !self.settings_open;
                    if self.settings_open {
                        self.shortcut = shortcut::Shortcut::load();
                    }
                }
                let right = rect.width() - 116.0;
                let response = cell(
                    ui,
                    span(rect, 258.0, (right - 348.0).max(120.0)),
                    Align::Min,
                    |ui| {
                        ui.add_sized(
                            ui.available_size(),
                            egui::TextEdit::singleline(&mut self.view.search_input)
                                .hint_text(
                                    RichText::new("搜索 LCSC 编号、型号、品牌、封装或描述")
                                        .color(colors.muted),
                                )
                                .margin(egui::Margin::symmetric(10, 6))
                                .vertical_align(Align::Center),
                        )
                    },
                );
                let focused = ui.input(|i| i.focused);
                if self.shortcut.is_some()
                    && focused
                    && !self.picker_focused
                    && !self.settings_open
                    && self.pending.is_none()
                    && self.info_dialog.is_none()
                {
                    response.request_focus();
                }
                self.picker_focused = focused;
                let clicked = cell(ui, span(rect, right - 82.0, 82.0), Align::Center, |ui| {
                    ui.add_sized([82.0, 34.0], primary(colors, "搜索"))
                        .clicked()
                });
                if clicked
                    || (response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                {
                    self.do_search();
                }
                cell(ui, span(rect, right + 10.0, 106.0), Align::Max, |ui| {
                    let label = if self.catalog_error.is_some() {
                        "目录不可用"
                    } else if self.catalog_loading {
                        "读取目录…"
                    } else if self.offline {
                        "离线目录"
                    } else {
                        "本地目录"
                    };
                    ui.label(RichText::new(label).size(12.0).color(colors.muted))
                        .on_hover_text(&self.data_dir_label);
                    let (dot, _) = ui.allocate_exact_size(Vec2::splat(8.0), egui::Sense::hover());
                    ui.painter().circle_filled(
                        dot.center(),
                        3.5,
                        if self.catalog_ready {
                            colors.success
                        } else {
                            colors.muted
                        },
                    );
                });
            });
    }

    fn show_category(&mut self, ctx: &egui::Context) {
        let colors = Palette::from(&ctx.style().visuals);
        let panel = egui::SidePanel::left("category_tree")
            .resizable(true)
            .default_width(self.view.category_width)
            .width_range(160.0..=360.0)
            .frame(
                egui::Frame::NONE
                    .fill(colors.inset)
                    .inner_margin(egui::Margin::symmetric(10, 10)),
            )
            .show(ctx, |ui| {
                ui.add_sized(
                    [ui.available_width(), 30.0],
                    egui::TextEdit::singleline(&mut self.view.category_filter)
                        .hint_text(RichText::new("筛选分类").color(colors.muted))
                        .vertical_align(Align::Center)
                        .margin(egui::Margin::symmetric(8, 4)),
                );
                ui.add_space(4.0);
                let needle = self.view.category_filter.trim().to_lowercase();
                let mut selection = None;
                let mut scroll = egui::ScrollArea::vertical()
                    .id_salt("category_scroll")
                    .auto_shrink([false, false]);
                if self.catalog_ready && std::mem::take(&mut self.restore_tree) {
                    scroll = scroll.vertical_scroll_offset(self.view.category_y);
                }
                let tree = scroll.show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    for node in &self.categories {
                        let matches = |name: &str| {
                            name.to_lowercase().contains(&needle)
                                || translate_second(name).to_lowercase().contains(&needle)
                        };
                        let top_match = needle.is_empty()
                            || node.label.to_lowercase().contains(&needle)
                            || node.raw.to_lowercase().contains(&needle);
                        let child_match = !needle.is_empty()
                            && node.children.iter().any(|(name, _)| matches(name));
                        if !top_match && !child_match {
                            continue;
                        }
                        let selected = self.view.selected_first.as_ref() == Some(&node.raw);
                        let expanded =
                            self.view.category_expanded.contains(&node.raw) || child_match;
                        let (toggle, clicked) = category_row(
                            ui,
                            &node.label,
                            node.count,
                            selected && self.view.selected_second.is_none(),
                            Some(expanded),
                        );
                        if toggle && !self.view.category_expanded.remove(&node.raw) {
                            self.view.category_expanded.insert(node.raw.clone());
                        }
                        if clicked {
                            selection = Some((node.raw.clone(), None));
                        }
                        if expanded {
                            for (child, count) in &node.children {
                                if !top_match && !matches(child) {
                                    continue;
                                }
                                if category_row(
                                    ui,
                                    translate_second(child),
                                    *count,
                                    selected && self.view.selected_second.as_ref() == Some(child),
                                    None,
                                )
                                .1
                                {
                                    selection = Some((node.raw.clone(), Some(child.clone())));
                                }
                            }
                        }
                    }
                });
                if self.catalog_ready {
                    self.view.category_y = tree.state.offset.y;
                }
                if let Some((first, second)) = selection {
                    self.select_category(first, second);
                }
            });
        self.view.category_width = panel.response.rect.width();
    }
    fn photo_active(&self) -> bool {
        self.view.thumbnail_mode.is_photo() && !self.offline
    }

    fn row_layout(&self) -> RowLayout {
        RowLayout::new(
            self.view.row_height,
            self.view.adaptive_font,
            self.photo_active(),
        )
    }

    fn show_workspace(&mut self, ctx: &egui::Context) -> Option<preview::HoverTarget> {
        let colors = Palette::from(&ctx.style().visuals);
        let mut hovered_preview = None;
        let mut requested = None;
        let layout = self.row_layout();
        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(colors.surface)
                    .inner_margin(egui::Margin::symmetric(14, 8)),
            )
            .show(ctx, |ui| {
                if let Some(message) = &self.catalog_error {
                    ui.add_space(64.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new("无法读取本地元件目录")
                                .size(18.0)
                                .color(colors.error),
                        );
                        ui.label(&self.data_dir_label);
                        ui.label(message);
                    });
                    return;
                }
                self.show_toolbar(ui);
                if self.view.filters_open {
                    self.show_facets(ui);
                }
                self.show_columns(ui);
                let rect = strip(ui, (ui.available_height() - 40.0).max(layout.row_height));
                let mut list = child(ui, rect, Layout::top_down(Align::Min));
                list.spacing_mut().item_spacing.y = 0.0;
                let mut visible_codes: Vec<String> = Vec::new();
                let has_rows = self
                    .result
                    .as_ref()
                    .is_some_and(|result| !result.rows.is_empty());
                if !has_rows {
                    list.centered_and_justified(|ui| {
                        let label = if self.catalog_loading {
                            "正在读取本地目录…"
                        } else if self.loading {
                            "正在查询元件…"
                        } else if self.last_error.is_some() {
                            "请检查查询条件后重试"
                        } else {
                            "没有匹配的元件，试试其他关键词或清除筛选"
                        };
                        ui.label(RichText::new(label).color(colors.muted));
                    });
                } else {
                    let selected_code = self.view.selected_code.clone();
                    let loading = self.loading;
                    let thumbs = &self.thumbs;
                    {
                        let rows = self
                            .result
                            .as_ref()
                            .map_or(&[][..], |result| result.rows.as_slice());
                        let mut scroll = egui::ScrollArea::vertical()
                            .id_salt("results")
                            .auto_shrink([false, false]);
                        if std::mem::take(&mut self.reset_scroll) {
                            scroll = scroll.vertical_scroll_offset(self.view.results_y);
                        }
                        let shown = scroll.show_rows(
                            &mut list,
                            layout.row_height,
                            rows.len(),
                            |ui, range| {
                                for part in &rows[range] {
                                    let thumb_texture = if layout.photo {
                                        thumbs.texture(&part.lcsc)
                                    } else {
                                        None
                                    };
                                    ui.push_id(&part.lcsc, |ui| {
                                        let actions = draw_product_row(
                                            ui,
                                            part,
                                            !loading,
                                            selected_code.as_deref() == Some(part.lcsc.as_str()),
                                            &layout,
                                            thumb_texture,
                                        );
                                        if layout.photo {
                                            visible_codes.push(part.lcsc.clone());
                                        }
                                        if let Some(anchor) = actions.thumb_hover {
                                            hovered_preview = Some(preview::HoverTarget {
                                                code: part.lcsc.clone(),
                                                mpn: part.mpn.clone(),
                                                brand: part.manufacturer.clone(),
                                                anchor,
                                            });
                                        }
                                        if actions.selected {
                                            self.view.selected_code = Some(part.lcsc.clone());
                                            self.inspector_part = Some(part.clone());
                                            self.inspector
                                                .select(self.data_dir.clone(), part);
                                        }
                                        if actions.place && self.pending.is_none() {
                                            self.view.selected_code = Some(part.lcsc.clone());
                                            self.inspector_part = Some(part.clone());
                                            self.inspector
                                                .select(self.data_dir.clone(), part);
                                            requested = Some(part.clone());
                                        }
                                        if let Some(url) = actions.open_url {
                                            ctx.open_url(egui::OpenUrl::new_tab(url));
                                        }
                                        if let Some(code) = actions.copied {
                                            self.status_message = format!("已复制 {code}");
                                            ctx.copy_text(code);
                                        }
                                    });
                                }
                            },
                        );
                        self.view.results_y = shown.state.offset.y;
                    }
                    if layout.photo {
                        self.thumbs.ensure_visible(&visible_codes);
                    }
                }
                self.show_pagination(ui);
            });
        if let Some(part) = requested {
            self.begin_placement(ctx, part);
        }
        hovered_preview
    }

    fn show_toolbar(&mut self, ui: &mut egui::Ui) {
        let colors = Palette::from(ui.visuals());
        let rect = strip(ui, 32.0);
        let left = rect.width() - 518.0;
        let title = self
            .view
            .applied_keyword
            .as_ref()
            .map(|s| format!("搜索 · {s}"))
            .unwrap_or_else(|| self.selected_label());
        cell(ui, span(rect, 0.0, left - 6.0), Align::Min, |ui| {
            ui.add(egui::Label::new(RichText::new(&title).size(15.0).strong()).truncate())
                .on_hover_text(title);
        });
        cell(ui, span(rect, left, 518.0), Align::Max, |ui| {
            if ui
                .add_sized(
                    [74.0, 28.0],
                    egui::Button::new(if self.view.filters_open {
                        "收起筛选"
                    } else {
                        "展开筛选"
                    }),
                )
                .clicked()
            {
                self.view.filters_open = !self.view.filters_open;
            }
            if ui
                .add_sized([46.0, 28.0], egui::Button::new("清除").frame(false))
                .clicked()
            {
                self.clear_filters();
            }
            let apply = ui
                .add_sized([56.0, 28.0], primary(colors, "应用"))
                .clicked();
            let mut instant_apply = false;
            egui::ComboBox::from_id_salt("library_filter")
                .selected_text(
                    self.view
                        .draft_library
                        .map(|lib| library_filter_label(Some(lib)))
                        .unwrap_or("全部库"),
                )
                .width(80.0)
                .show_ui(ui, |ui| {
                    for value in [
                        None,
                        Some(LibraryType::Basic),
                        Some(LibraryType::Preferred),
                        Some(LibraryType::Extended),
                    ] {
                        if ui
                            .selectable_value(
                                &mut self.view.draft_library,
                                value,
                                library_filter_label(value),
                            )
                            .clicked()
                        {
                            instant_apply = true;
                        }
                    }
                });
            if ui.checkbox(&mut self.view.draft_in_stock, "仅有货").changed() {
                instant_apply = true;
            }
            let max = price_input(ui, &mut self.view.draft_max, "最高价");
            ui.label(RichText::new("–").color(colors.muted));
            let min = price_input(ui, &mut self.view.draft_min, "最低价");
            if apply || min || max || instant_apply {
                self.apply_filters();
            }
        });
    }

    fn show_facets(&mut self, ui: &mut egui::Ui) {
        let colors = Palette::from(ui.visuals());
        let rect = strip(ui, 126.0);
        let span_width = rect.width() - 3.0 * 12.0;
        let mut left = 0.0;
        for (i, (title, options, selected)) in [
            (
                "品牌",
                &self.facet_options.brands,
                &mut self.view.draft_brands,
            ),
            (
                "封装",
                &self.facet_options.packages,
                &mut self.view.draft_packages,
            ),
            (
                "容值",
                &self.facet_options.capacitances,
                &mut self.view.draft_capacitances,
            ),
            (
                "精度",
                &self.facet_options.tolerances,
                &mut self.view.draft_tolerances,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let width = span_width * self.view.facet_widths[i];
            let y = facet_column(
                ui,
                span(rect, left, width),
                title,
                &mut self.view.facet_filters[i],
                options,
                selected,
                self.restore_facets.then_some(self.view.facet_offsets[i]),
            );
            if self.result.is_some() {
                self.view.facet_offsets[i] = y;
            }
            left += width;
            if i < 3 {
                let grip = span(rect, left, 12.0);
                let response = ui
                    .interact(
                        grip,
                        ui.make_persistent_id(("resize", i)),
                        egui::Sense::click_and_drag(),
                    )
                    .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
                ui.painter().vline(
                    grip.center().x,
                    grip.y_range(),
                    Stroke::new(
                        1.0,
                        if response.hovered() || response.dragged() {
                            colors.accent
                        } else {
                            colors.divider
                        },
                    ),
                );
                if response.double_clicked() {
                    self.view.facet_widths = DEFAULT_FACET_WIDTHS;
                } else if response.dragged() {
                    let min = 0.17;
                    let delta = (response.drag_delta().x / span_width).clamp(
                        min - self.view.facet_widths[i],
                        self.view.facet_widths[i + 1] - min,
                    );
                    self.view.facet_widths[i] += delta;
                    self.view.facet_widths[i + 1] -= delta;
                }
                left += 12.0;
            }
        }
        if self.result.is_some() {
            self.restore_facets = false;
        }
    }

    fn show_columns(&mut self, ui: &mut egui::Ui) {
        let colors = Palette::from(ui.visuals());
        let rect = strip(ui, 30.0);
        ui.painter().rect_filled(rect, 4, colors.inset);
        let layout = self.row_layout();
        let columns = Columns::new(rect, layout.col_scale);
        let thumb_inset = layout.thumb_side + 10.0;
        let model_area = if columns.model.width() >= thumb_inset + 208.0 {
            columns.model_text_with_inset(thumb_inset)
        } else {
            columns.model
        };
        for (area, title) in [
            (model_area, "型号 / 描述"),
            (columns.brand, "品牌 / 封装"),
            (columns.code, "编号 / 库类型"),
        ] {
            cell(ui, area, Align::Min, |ui| {
                ui.label(RichText::new(title).size(12.0).color(colors.muted));
            });
        }
        let price = match self.view.sort {
            UiSort::PriceAsc => "↑ 最低价",
            UiSort::PriceDesc => "↓ 最低价",
            _ => "最低价",
        };
        let stock = if self.view.sort == UiSort::StockDesc {
            "↓ 库存"
        } else {
            "库存"
        };
        if sort_link(ui, columns.price, price, price != "最低价") {
            self.cycle_price_sort();
        }
        if sort_link(
            ui,
            columns.stock,
            stock,
            self.view.sort == UiSort::StockDesc,
        ) {
            self.cycle_stock_sort();
        }
        ui.painter().text(
            columns.actions.center(),
            Align2::CENTER_CENTER,
            "操作",
            FontId::proportional(12.0),
            colors.muted,
        );
    }

    fn show_pagination(&mut self, ui: &mut egui::Ui) {
        let colors = Palette::from(ui.visuals());
        let total = self.result.as_ref().map(|r| r.total).unwrap_or(0);
        let pages = total.div_ceil(self.view.page_size).max(1);
        let page = self.view.page.min(pages - 1);
        let rect = strip(ui, 36.0);
        ui.painter()
            .hline(rect.x_range(), rect.top(), Stroke::new(1.0, colors.divider));
        let right = rect.width() - 454.0;
        cell(ui, span(rect, 0.0, right - 8.0), Align::Min, |ui| {
            let (message, color) = if let Some(error) = &self.last_error {
                (error.clone(), colors.error)
            } else if self.catalog_loading {
                ("正在读取目录…".to_owned(), colors.muted)
            } else if self.loading {
                // Most indexed changes complete within a frame or two. Don't
                // flash a transient message for them or animate the whole list.
                let delay = std::time::Duration::from_millis(120);
                let elapsed = self.busy_since.elapsed();
                if self.result.is_some() && elapsed < delay {
                    ui.ctx().request_repaint_after(delay - elapsed);
                    (format!("{} 个元件", format_count(total)), colors.muted)
                } else if self.result.is_some() {
                    ("正在更新，暂显示上次结果…".to_owned(), colors.accent)
                } else {
                    ("正在查询…".to_owned(), colors.accent)
                }
            } else {
                (
                    if let Some(target) = self
                        .kicad
                        .as_ref()
                        .filter(|h| h.cursor && self.status_message.is_empty())
                    {
                        format!(
                            "{} 个元件 · {} · 选用后替换剪贴板并跟随光标",
                            format_count(total),
                            target.target
                        )
                    } else {
                        format!("{} 个元件   {}", format_count(total), self.status_message)
                    },
                    colors.muted,
                )
            };
            ui.add(egui::Label::new(RichText::new(&message).color(color).size(12.0)).truncate())
                .on_hover_text(message);
        });
        let mut goto = None;
        cell(ui, span(rect, right, 454.0), Align::Max, |ui| {
            let old_size = self.view.page_size;
            egui::ComboBox::from_id_salt("page_size")
                .selected_text(format!("{} 条/页", self.view.page_size))
                .width(86.0)
                .show_ui(ui, |ui| {
                    for size in [10, 20, 50, 100] {
                        ui.selectable_value(
                            &mut self.view.page_size,
                            size,
                            format!("{size} 条/页"),
                        );
                    }
                });
            if self.view.page_size != old_size {
                goto = Some(0);
            }
            if ui
                .add_enabled(page + 1 < pages, egui::Button::new("末页"))
                .clicked()
            {
                goto = Some(pages - 1);
            }
            if ui
                .add_enabled(page + 1 < pages, egui::Button::new("下页"))
                .clicked()
            {
                goto = Some(page + 1);
            }
            // Reserve the same space for a single page and five-digit page counts.
            ui.add_sized(
                [65.0, 26.0],
                egui::Label::new(format!("/ {}", format_count(pages))).truncate(),
            );
            let edit = ui.add_sized(
                [56.0, 26.0],
                egui::TextEdit::singleline(&mut self.page_input)
                    .vertical_align(Align::Center)
                    .horizontal_align(Align::Center),
            );
            if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                if let Ok(value) = self.page_input.trim().parse::<usize>() {
                    if (1..=pages).contains(&value) {
                        goto = Some(value - 1);
                    }
                }
                self.page_input = (page + 1).to_string();
            }
            if ui
                .add_enabled(page > 0, egui::Button::new("上页"))
                .clicked()
            {
                goto = Some(page.saturating_sub(1));
            }
            if ui
                .add_enabled(page > 0, egui::Button::new("首页"))
                .clicked()
            {
                goto = Some(0);
            }
        });
        if let Some(target) = goto {
            self.view.page = target;
            self.schedule_search();
        }
    }
    fn show_settings_popup(&mut self, ctx: &egui::Context) {
        let colors = Palette::from(&ctx.style().visuals);
        if !self.settings_open {
            return;
        }
        let anchor = self.settings_anchor.unwrap_or_else(|| {
            egui::Rect::from_min_size(egui::pos2(196.0, 48.0), Vec2::new(48.0, 28.0))
        });
        let screen = ctx.screen_rect();
        let width = 300.0;
        let pos = egui::pos2(
            anchor.left().clamp(
                screen.left() + 8.0,
                (screen.right() - width - 8.0).max(screen.left() + 8.0),
            ),
            (anchor.bottom() + 6.0).clamp(
                screen.top() + 8.0,
                (screen.bottom() - 310.0).max(screen.top() + 8.0),
            ),
        );
        let offline = self.offline;
        let mut close = false;
        let mut reset = false;
        let area = egui::Area::new(egui::Id::new("display_settings_popup"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                let frame = egui::Frame::NONE
                    .fill(colors.raised)
                    .stroke(Stroke::new(1.0, colors.outline))
                    .corner_radius(8)
                    .inner_margin(egui::Margin::same(12))
                    .shadow(egui::Shadow {
                        offset: [0, 4],
                        blur: 16,
                        spread: 0,
                        color: colors.shadow,
                    });
                frame.show(ui, |ui| {
                    ui.set_width(width - 24.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("显示设置").size(13.5).strong());
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("×").size(16.0).color(colors.muted),
                                    )
                                    .frame(false)
                                    .min_size(Vec2::new(22.0, 22.0)),
                                )
                                .on_hover_text("关闭设置")
                                .clicked()
                            {
                                close = true;
                            }
                        });
                    });
                    ui.add_space(2.0);
                    ui.separator();
                    ui.add_space(4.0);
                    ui.label(RichText::new("外观主题").size(12.0).color(colors.muted));
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.view.theme_mode, ThemeMode::System, "跟随系统");
                        ui.selectable_value(&mut self.view.theme_mode, ThemeMode::Light, "浅色");
                        ui.selectable_value(&mut self.view.theme_mode, ThemeMode::Dark, "深色");
                    });
                    ui.add_space(4.0);
                    ui.checkbox(&mut self.view.custom_titlebar, "自建标题栏（隐藏系统边框）");
                    ui.add_space(4.0);
                    ui.separator();
                    ui.add_space(4.0);
                    ui.label(RichText::new("缩略图").size(12.0).color(colors.muted));
                    ui.horizontal(|ui| {
                        ui.selectable_value(
                            &mut self.view.thumbnail_mode,
                            ThumbnailMode::Simple,
                            "简易图标",
                        );
                        let photo = ui.add_enabled(
                            !offline,
                            egui::SelectableLabel::new(
                                self.view.thumbnail_mode == ThumbnailMode::Photo,
                                "实物图片",
                            ),
                        );
                        if photo.clicked() {
                            self.view.thumbnail_mode = ThumbnailMode::Photo;
                        }
                        if offline {
                            photo.on_disabled_hover_text("离线模式不发网络请求，仅显示简易图标");
                        }
                    });
                    ui.add_space(2.0);
                    let hint = if offline && self.view.thumbnail_mode == ThumbnailMode::Photo {
                        "离线模式：实物缩略图不可用，当前按简易图标显示。"
                    } else if self.view.thumbnail_mode == ThumbnailMode::Photo {
                        "实物图片：按需联网加载当前可见行，仅在本次会话内存中保留（上限 512 张），退出即清除；悬停缩略图仍会实时放大预览。"
                    } else {
                        "简易图标：本地绘制封装示意，不发起网络请求；悬停缩略图仍可实时放大查看实物图。"
                    };
                    ui.label(RichText::new(hint).size(11.0).color(colors.muted));
                    ui.add_space(8.0);
                    ui.label(RichText::new("行高（所有行统一）").size(12.0).color(colors.muted));
                    ui.add(
                        egui::Slider::new(
                            &mut self.view.row_height,
                            MIN_ROW_HEIGHT..=MAX_ROW_HEIGHT,
                        )
                        .step_by(1.0)
                        .suffix(" px"),
                    );
                    ui.add_space(6.0);
                    ui.checkbox(&mut self.view.adaptive_font, "自适应字体布局");
                    let adaptive_hint = if self.view.adaptive_font {
                        "已开启：字号、列宽、按钮与缩略图随行高同步缩放，超出列宽自动截断。"
                    } else {
                        "已关闭：保持基础字号与列宽，仅调整行高和内边距。"
                    };
                    ui.label(RichText::new(adaptive_hint).size(11.0).color(colors.muted));
                    if let Some(shortcut) = &mut self.shortcut {
                        shortcut.show(ui);
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("恢复默认").clicked() {
                            reset = true;
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add(primary(colors, "完成")).clicked() {
                                close = self.shortcut.as_mut().is_none_or(|s| s.save());
                            }
                        });
                    });
                });
            });
        if reset {
            self.view.thumbnail_mode = ThumbnailMode::Simple;
            self.view.row_height = ROW_HEIGHT;
            self.view.adaptive_font = true;
            self.view.theme_mode = ThemeMode::System;
            self.view.custom_titlebar = false;
        }
        if close {
            self.settings_open = false;
        }
        let popup_rect = area.response.rect;
        if ctx.input(|i| i.pointer.any_pressed()) {
            if let Some(pointer) = ctx.input(|i| i.pointer.interact_pos()) {
                if !popup_rect.contains(pointer) && !anchor.contains(pointer) {
                    self.settings_open = false;
                }
            }
        }
    }

    fn show_dialogs(&mut self, ctx: &egui::Context) {
        let colors = Palette::from(&ctx.style().visuals);
        if let Some((title, message)) = self.info_dialog.clone() {
            let mut open = true;
            let mut close = false;
            egui::Window::new(title)
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
                .open(&mut open)
                .show(ctx, |ui| {
                    ui.set_max_width(460.0);
                    ui.label(RichText::new(message).size(13.0).color(colors.text));
                    ui.add_space(12.0);
                    if ui
                        .add(primary(colors, "知道了").min_size(Vec2::new(82.0, 28.0)))
                        .clicked()
                    {
                        close = true;
                    }
                });
            if !open || close {
                self.info_dialog = None;
            }
        }
        if let Some(part) = &self.place_dialog {
            let mut allowed = self.kicad.is_none();
            let mut open = true;
            let mut close = false;
            let mut confirm = false;
            let pcb_count = self.kicad.as_ref().and_then(|host| host.pcb_count);
            let mut replace = false;
            egui::Window::new("选用元件")
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
                .open(&mut open)
                .show(ctx, |ui| {
                    ui.set_width(380.0);
                    ui.label(RichText::new(&part.mpn).size(17.0).strong());
                    ui.horizontal(|ui| {
                        ui.label(format!(
                            "{}   ·   {}   ·   {}",
                            part.lcsc, part.manufacturer, part.package,
                        ));
                        draw_library_badge(ui, part.library_type, 11.5);
                        let (economy_hint, mount_hint) = widgets::smt_process_hint(part);
                        ui.label(
                            RichText::new(format!("{economy_hint} · {mount_hint}"))
                                .size(11.0)
                                .color(colors.muted),
                        );
                    });
                    ui.label(&part.description);
                    let specs = extract_key_specs(&part.description);
                    if !specs.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                            for spec in specs {
                                egui::Frame::NONE
                                    .fill(colors.inset)
                                    .stroke(Stroke::new(1.0, colors.divider))
                                    .corner_radius(3)
                                    .inner_margin(egui::Margin::symmetric(5, 1))
                                    .show(ui, |ui| {
                                        ui.label(RichText::new(spec).size(11.0).color(colors.text));
                                    });
                            }
                        });
                    }
                    ui.separator();
                    self.inspector.show_compact_preview(ui, &part.lcsc);
                    if let Some(host) = &self.kicad {
                        ui.strong(format!("KiCad 11 · {}", host.target));
                        if let Some(count) = host.pcb_count.filter(|&n| n > 0) {
                            ui.label(format!("为已选的 {count} 个封装预览同一料号的字段变更"));
                            ui.label(if count == 1 {
                                "可仅更新字段，或先核对焊盘和网络再替换封装。"
                            } else {
                                "批量模式仅更新字段，不替换封装。"
                            });
                            allowed = true;
                        } else if let Some(choice) = host.choice(part) {
                            ui.label(format!("{} · {}", choice.symbol, choice.value));
                            ui.label(&choice.footprint);
                            ui.horizontal(|ui| {
                                for (axis, v) in ["X", "Y"].into_iter().zip(&mut self.placement_mm)
                                {
                                    ui.label(axis);
                                    ui.add(
                                        egui::DragValue::new(v)
                                            .speed(0.1)
                                            .range(0.01..=2000.)
                                            .suffix(" mm"),
                                    );
                                }
                            });
                            ui.colored_label(
                                colors.muted,
                                "直接放置到指定坐标，请确认该处为空白。",
                            );
                            allowed = true;
                        } else {
                            ui.colored_label(
                                colors.error,
                                "尚未核实原生映射。测试支持 C25804 和 C14663。",
                            );
                        }
                    } else {
                        ui.colored_label(colors.muted, "仅记录本次选择，不会写入 KiCad 工程。");
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.button("复制编号").clicked() {
                            ctx.copy_text(part.lcsc.clone());
                            self.status_message = format!("已复制 {}", part.lcsc);
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let label = if pcb_count.is_some_and(|n| n > 0) {
                                "预览字段变更"
                            } else if self.kicad.is_some() {
                                "确认坐标放置"
                            } else {
                                "确认选择"
                            };
                            let button = ui.add_enabled(allowed, primary(colors, label));
                            #[cfg(test)]
                            ctx.data_mut(|d| {
                                d.insert_temp(egui::Id::new("test-confirm"), button.rect)
                            });
                            confirm = button.clicked();
                            if pcb_count == Some(1) {
                                replace = ui.button("预览封装替换").clicked();
                                confirm |= replace;
                            }
                            close = ui.button("取消").clicked();
                        });
                    });
                });
            if confirm {
                if self.kicad.is_some() {
                    let result = if pcb_count.is_some() {
                        placement::emit(serde_json::json!({
                            "action": if replace {"replace"} else {"fields"},
                            "part":part,
                            "focus_granted":placement::grant_host_focus()
                        }))
                    } else {
                        send_placement(std::io::stdout().lock(), part, self.placement_mm)
                    };
                    if let Err(err) = result {
                        self.status_message = format!("无法发送放置请求 · {err}");
                        return;
                    }
                    if pcb_count.is_none() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
                self.confirm_part(part.lcsc.clone(), part.mpn.clone());
            }
            if !open || close || confirm {
                self.place_dialog = None;
            }
        }
    }

    fn confirm_part(&mut self, code: String, mpn: String) {
        self.status_message = format!("已选用 {code} · {mpn}");
        self.view.selected_code = Some(code);
        if self.view.save(&self.session_dir).is_err() {
            self.status_message.push_str(" · 无法保存浏览位置");
        }
    }
}

impl eframe::App for PickerApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // UI 线程只轮询已经完成的后台结果，不打开 SQLite、不执行匹配。
        let mode = self.view.theme_mode;
        ctx.set_theme(mode.to_egui());
        let want_decorations = !self.view.custom_titlebar;
        if self.applied_decorations != Some(want_decorations) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(want_decorations));
            self.applied_decorations = Some(want_decorations);
        }
        self.poll_worker();
        self.thumbs.poll(ctx);
        self.preview.poll(ctx);
        self.inspector.poll();
        self.show_custom_titlebar(ctx);
        self.show_header(ctx);
        self.show_category(ctx);
        if let Some(part) = self.inspector_part.clone() {
            let ready = !self.loading && self.pending.is_none();
            if self.inspector.show_panel(ctx, &part, ready) && ready {
                self.begin_placement(ctx, part);
            }
        }
        let hovered_preview = self.show_workspace(ctx);
        // In photo-thumbnail mode the real image is already in the session
        // cache: enlarge it immediately while the high-res live preview
        // upgrades it in the background.
        let inline_photo = if self.photo_active() {
            hovered_preview
                .as_ref()
                .and_then(|target| self.thumbs.texture(&target.code).cloned())
        } else {
            None
        };
        let blocked_preview = self.info_dialog.is_some()
            || self.place_dialog.is_some()
            || self.settings_open
            || self.pending.is_some();
        self.preview
            .update(ctx, hovered_preview, blocked_preview, inline_photo.as_ref());
        self.preview.show_popup(ctx);
        self.show_settings_popup(ctx);
        self.show_dialogs(ctx);
        self.poll_placement(ctx);
        if mode != self.view.theme_mode {
            ctx.request_repaint();
        }
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        Palette::from(visuals).surface.to_normalized_gamma_f32()
    }
}

impl Drop for PickerApp {
    fn drop(&mut self) {
        if self.catalog_ready && self.view.save(&self.session_dir).is_err() {
            ui_trace("cannot save picker view on close");
        }
        if let Some(interrupt) = &self.interrupt {
            interrupt();
        }
        // Non-blocking: the worker exits after its current operation.  Do not
        // join here, because joining could block the UI/window teardown.
        let _ = self.request_tx.send(WorkerRequest::Shutdown);
    }
}

/// Background worker owning the SQLite connection.  All catalog opens,
/// category aggregation, FTS searches, sorting, price filtering, and facet
/// sampling happen here.  The egui thread communicates only via channels.
fn worker_main(
    catalog_path: PathBuf,
    cache_dir: Option<PathBuf>,
    request_rx: Receiver<WorkerRequest>,
    response_tx: Sender<WorkerResponse>,
    ctx: egui::Context,
) {
    ui_trace(format!("worker opening {}", catalog_path.display()));
    let mut db = match CatalogDb::open_read_only(&catalog_path) {
        Ok(db) => db,
        Err(error) => {
            ui_trace(format!("worker open failed: {error}"));
            let _ = response_tx.send(WorkerResponse::OpenFailed {
                message: format!(
                    "无法打开本地目录库：{error}\n请使用 --catalog 指定 catalog.db，或先运行 lcsc-picker catalog-update。"
                ),
            });
            ctx.request_repaint();
            return;
        }
    };
    let prepared = if let Some(dir) = cache_dir {
        db.prepare_cached_browse_index(&dir).map(|(counts, hit)| {
            ui_trace(format!("browse cache hit={hit}"));
            counts
        })
    } else {
        db.prepare_browse_index()
    };
    let counts = match prepared.or_else(|error| {
        ui_trace(format!("browse index unavailable, using SQL: {error}"));
        db.categories()
    }) {
        Ok(counts) => counts,
        Err(error) => {
            ui_trace(format!("worker categories failed: {error}"));
            let _ = response_tx.send(WorkerResponse::OpenFailed {
                message: format!("读取本地目录分类失败：{error}"),
            });
            ctx.request_repaint();
            return;
        }
    };
    if response_tx
        .send(WorkerResponse::Opened {
            counts,
            interrupt: Box::new(db.interrupt_callback()),
        })
        .is_err()
    {
        return;
    }
    ui_trace("worker sent Opened and requesting repaint");
    ctx.request_repaint();

    let mut cache = std::collections::VecDeque::<(SearchQuery, FacetOptions)>::new();
    let mut pending = None;
    while let Some(request) = pending.take().or_else(|| request_rx.recv().ok()) {
        let WorkerRequest::Search {
            request_id,
            query,
            facet_query,
        } = latest_request(request, &request_rx)
        else {
            break;
        };
        let started = std::time::Instant::now();
        ui_trace(format!("worker search start id={request_id}"));
        let cached = cache.iter().position(|(key, _)| key == &facet_query);
        // On a fresh first page, one stock-ordered read supplies both the page and its sample.
        let combined = cached.is_none()
            && query.offset == 0
            && query.limit <= facet_query.limit
            && (SearchQuery {
                limit: facet_query.limit,
                ..query.clone()
            }) == facet_query;
        let result = db.search(if combined { &facet_query } else { &query });
        if let Ok(newer) = request_rx.try_recv() {
            pending = Some(newer);
            continue;
        }
        let response = match result {
            Ok(mut result) => {
                let facets = if let Some(i) = cached {
                    cache.remove(i).unwrap().1
                } else if combined {
                    let options = facet_options(&result.rows);
                    result.limit = query.limit;
                    result.rows.truncate(query.limit);
                    options
                } else {
                    match db.search(&facet_query) {
                        Ok(sample) => facet_options(&sample.rows),
                        Err(error) => {
                            if response_tx
                                .send(WorkerResponse::SearchFailed {
                                    request_id,
                                    message: error.to_string(),
                                })
                                .is_err()
                            {
                                break;
                            }
                            ctx.request_repaint();
                            continue;
                        }
                    }
                };
                cache.push_front((facet_query, facets.clone()));
                cache.truncate(12);
                WorkerResponse::SearchCompleted {
                    request_id,
                    result,
                    facets,
                }
            }
            Err(error) => WorkerResponse::SearchFailed {
                request_id,
                message: error.to_string(),
            },
        };
        if response_tx.send(response).is_err() {
            break;
        }
        ui_trace(format!(
            "worker sent response id={request_id} elapsed_ms={} facet_cache={}",
            started.elapsed().as_millis(),
            cached.is_some()
        ));
        ctx.request_repaint();
    }
}

fn latest_request(mut current: WorkerRequest, rx: &Receiver<WorkerRequest>) -> WorkerRequest {
    while !matches!(current, WorkerRequest::Shutdown) {
        let Ok(next) = rx.try_recv() else { break };
        current = next;
    }
    current
}

fn ui_trace(message: impl AsRef<str>) {
    let Ok(path) = std::env::var("LCSC_PICKER_UI_TRACE") else {
        return;
    };
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{millis} {}", message.as_ref());
    }
}

fn facet_options(rows: &[CatalogPart]) -> FacetOptions {
    let mut brands: BTreeMap<String, usize> = BTreeMap::new();
    let mut packages: BTreeMap<String, usize> = BTreeMap::new();
    let mut caps: BTreeMap<String, usize> = BTreeMap::new();
    let mut tols: BTreeMap<String, usize> = BTreeMap::new();
    for part in rows {
        if !part.manufacturer.trim().is_empty() {
            *brands.entry(part.manufacturer.clone()).or_default() += 1;
        }
        if !part.package.trim().is_empty() {
            *packages.entry(part.package.clone()).or_default() += 1;
        }
        if let Some(value) = extract_capacitance(&part.description) {
            *caps.entry(value).or_default() += 1;
        }
        if let Some(value) = extract_tolerance(&part.description) {
            *tols.entry(value).or_default() += 1;
        }
    }
    fn sorted_freq(map: BTreeMap<String, usize>, limit: usize) -> Vec<String> {
        let mut items: Vec<_> = map.into_iter().collect();
        items.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        items
            .into_iter()
            .take(limit)
            .map(|(value, _)| value)
            .collect()
    }
    let brand_options = sorted_freq(brands, 40);
    let mut package_options: Vec<String> = packages.into_keys().collect();
    package_options.sort();
    package_options.truncate(80);
    let cap_options = sorted_freq(caps, 40);
    let tol_options = sorted_freq(tols, 30);
    FacetOptions {
        brands: brand_options,
        packages: package_options,
        capacitances: cap_options,
        tolerances: tol_options,
    }
}

fn default_data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("lcsc-picker")
        .join("dev-data")
}

fn build_categories(counts: Vec<CategoryCount>) -> Vec<CategoryNode> {
    let mut grouped: BTreeMap<String, BTreeMap<String, u64>> = BTreeMap::new();
    for entry in counts {
        *grouped
            .entry(entry.first)
            .or_default()
            .entry(entry.second)
            .or_default() += entry.count;
    }
    let mut nodes: Vec<CategoryNode> = grouped
        .into_iter()
        .map(|(raw, children)| {
            let count = children.values().sum();
            let mut child_vec: Vec<(String, u64)> = children.into_iter().collect();
            child_vec.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            CategoryNode {
                label: category_label(&raw).to_owned(),
                raw,
                count,
                children: child_vec,
            }
        })
        .collect();
    nodes.sort_by(|a, b| {
        category_order(&a.raw)
            .cmp(&category_order(&b.raw))
            .then_with(|| b.count.cmp(&a.count))
    });
    nodes
}

fn category_order(raw: &str) -> usize {
    CATEGORY_ORDER
        .iter()
        .position(|(key, _)| *key == raw)
        .unwrap_or(usize::MAX)
}

fn category_label(raw: &str) -> &str {
    CATEGORY_ORDER
        .iter()
        .find(|(key, _)| *key == raw)
        .map(|(_, label)| *label)
        .unwrap_or(raw)
}

fn library_filter_label(value: Option<LibraryType>) -> &'static str {
    match value {
        None => "全部",
        Some(LibraryType::Basic) => "基础库",
        Some(LibraryType::Preferred) => "优选库",
        Some(LibraryType::Extended) => "扩展库",
        Some(LibraryType::Unknown) => "未知",
    }
}

fn format_count(value: usize) -> String {
    let raw = value.to_string();
    let mut out = String::new();
    for (index, ch) in raw.chars().enumerate() {
        if index > 0 && (raw.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn extract_capacitance(description: &str) -> Option<String> {
    for token in description.split_whitespace() {
        let token = token.trim_matches(|c: char| ",;()[]".contains(c));
        let upper = token.to_ascii_uppercase();
        let matches_suffix = ["PF", "NF", "UF", "MF", "μF", "µF"]
            .iter()
            .any(|suffix| upper.ends_with(suffix) || token.ends_with(suffix));
        if matches_suffix && token.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            return Some(token.to_owned());
        }
    }
    None
}

fn extract_tolerance(description: &str) -> Option<String> {
    for token in description.split_whitespace() {
        if !token.contains('%') {
            continue;
        }
        if token.contains('±')
            || token.contains('+')
            || token.contains('-')
            || token.starts_with('±')
        {
            return Some(
                token
                    .trim_matches(|c: char| ",;()[]".contains(c))
                    .to_owned(),
            );
        }
    }
    None
}

fn format_price_break(price: &PriceBreak) -> String {
    if price.price < 1.0 {
        format!("{}+: ¥ {:.4}", price.start, price.price)
    } else {
        format!("{}+: ¥ {:.2}", price.start, price.price)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lcsc_catalog::{initialize_empty_catalog, insert_catalog_row, write_meta, CatalogMeta};
    use std::time::Duration;

    fn sample_part() -> CatalogPart {
        CatalogPart {
            lcsc: "C14663".into(),
            first_category: "Capacitors".into(),
            second_category: "Multilayer Ceramic Capacitors (MLCC)".into(),
            mpn: "CC0603KRX7R9BB104".into(),
            package: "0603".into(),
            solder_joint: "0".into(),
            manufacturer: "YAGEO".into(),
            library_type: LibraryType::Basic,
            description: "100nF 50V X7R ±10% 0603 Multilayer Ceramic Capacitors".into(),
            datasheet: "https://example.invalid/C14663.pdf".into(),
            price_breaks: vec![PriceBreak {
                start: 1,
                end: None,
                price: 0.004,
            }],
            stock: 30_470_568,
        }
    }

    #[test]
    fn kicad_selection_requires_exact_identity_and_frames_one_message() {
        let host: KiCadTarget = serde_json::from_value(serde_json::json!({
            "target":"Test · /", "parts":{"C14663":{"mpn":"CC0603KRX7R9BB104",
            "symbol":"Device:C","value":"100nF","footprint":"Capacitor_SMD:C_0603_1608Metric"}}
        }))
        .unwrap();
        let mut p = sample_part();
        assert!(host.choice(&p).is_some());
        p.description.push_str("\nLCSC11 invalid");
        let mut pipe = Vec::new();
        send_placement(&mut pipe, &p, [123.45, 75.0]).unwrap();
        let text = String::from_utf8(pipe).unwrap();
        assert_eq!(text.lines().count(), 1);
        let msg: serde_json::Value =
            serde_json::from_str(text.strip_prefix("LCSC11 ").unwrap()).unwrap();
        assert_eq!(msg["part"]["description"], p.description);
        assert_eq!(msg["x"], 123.45);
        p.package = "0402".into();
        assert!(host.choice(&p).is_none());
        p.package = "0603".into();
        p.mpn.clear();
        assert!(host.choice(&p).is_none());
    }

    #[test]
    #[ignore = "run from kicad/smoke.py with an isolated KiCad server"]
    fn kicad_confirm_from_real_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut app = PickerApp::new(
            &cc,
            Args {
                catalog: Some(std::env::var_os("LCSC_BENCH_CATALOG").unwrap().into()),
                data_dir: Some(dir.path().into()),
                category: None,
                keyword: Some("C14663".into()),
                offline: true,
                renderer: crate::RendererChoice::Glow,
            },
        );
        assert!(app.kicad.is_some());
        // A fresh isolated data directory builds the entire browse index.
        let start = std::time::Instant::now();
        while app.catalog_loading || app.loading {
            app.poll_worker();
            assert!(start.elapsed() < Duration::from_secs(60));
            thread::sleep(Duration::from_millis(5));
        }
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        let part = app
            .result
            .as_ref()
            .unwrap()
            .rows
            .iter()
            .find(|p| p.lcsc == "C14663")
            .unwrap()
            .clone();
        app.place_dialog = Some(part);
        app.placement_mm = [127.0, 76.2];
        let mut frame = eframe::Frame::_new_kittest();
        for _ in 0..4 {
            render_hover_frame(&ctx, &mut frame, &mut app, vec![]);
        }
        let pos = ctx
            .data(|d| d.get_temp::<egui::Rect>(egui::Id::new("test-confirm")))
            .unwrap()
            .center();
        for pressed in [true, false] {
            render_hover_frame(
                &ctx,
                &mut frame,
                &mut app,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        pressed,
                        button: egui::PointerButton::Primary,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
        assert!(app.place_dialog.is_none());
        assert_eq!(app.view.selected_code.as_deref(), Some("C14663"));
    }

    #[test]
    fn confirm_and_reopen_restore_view_without_replaying_actions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catalog.db");
        initialize_empty_catalog(&path).unwrap();
        for n in 0..35 {
            let mut part = sample_part();
            part.lcsc = format!("C{n:06}");
            insert_catalog_row(&path, &part).unwrap();
        }
        let open = |keyword: Option<String>| {
            let cc = eframe::CreationContext::_new_kittest(egui::Context::default());
            let mut app = PickerApp::new(
                &cc,
                Args {
                    catalog: Some(path.clone()),
                    data_dir: Some(dir.path().to_owned()),
                    category: None,
                    keyword,
                    offline: true,
                    renderer: crate::RendererChoice::Glow,
                },
            );
            let start = std::time::Instant::now();
            while app.catalog_loading || app.loading {
                app.poll_worker();
                assert!(start.elapsed() < Duration::from_secs(5));
                thread::sleep(Duration::from_millis(1));
            }
            assert!(app.last_error.is_none(), "{:?}", app.last_error);
            app
        };
        let mut app = open(None);
        app.view.selected_second = Some(sample_part().second_category);
        app.view.category_expanded.insert("Capacitors".into());
        app.view.category_filter = "电".into();
        app.view.page = 1;
        app.view.page_size = 20;
        app.view.thumbnail_mode = ThumbnailMode::Photo;
        app.view.row_height = 88.0;
        app.view.adaptive_font = false;
        app.view.results_y = 124.0;
        app.view.category_width = 262.0;
        app.view.filters_open = false;
        app.view.applied_packages.insert("0603".into());
        app.view.draft_packages.insert("0402".into());
        app.view.sort = UiSort::PriceDesc;
        app.confirm_part("C000023".into(), "test".into());
        let session = app.session_dir.clone();
        assert_eq!(ViewState::load(&session).unwrap().page, 1);
        assert!(ViewState::load(&session::session_dir(
            dir.path(),
            &dir.path().join("other.db")
        ))
        .is_none());
        drop(app);
        let restored = open(None);
        assert_eq!(restored.view.selected_code.as_deref(), Some("C000023"));
        assert_eq!(restored.view.category_width, 262.0);
        assert_eq!(restored.view.results_y, 124.0);
        assert_eq!(restored.view.thumbnail_mode, ThumbnailMode::Photo);
        assert_eq!(restored.view.row_height, 88.0);
        assert!(!restored.view.adaptive_font);
        assert_eq!(restored.view.sort, UiSort::PriceDesc);
        assert_eq!(
            restored.view.selected_second,
            Some(sample_part().second_category)
        );
        assert!(restored.view.category_expanded.contains("Capacitors"));
        assert!(restored.view.draft_packages.contains("0402"));
        assert!(!restored.view.filters_open);
        assert_eq!(restored.result.as_ref().unwrap().offset, 20);
        assert_eq!(restored.result.as_ref().unwrap().rows[3].lcsc, "C000023");
        assert!(restored.place_dialog.is_none());
        drop(restored);
        let explicit = open(Some("C000001".into()));
        assert_eq!(explicit.view.applied_keyword.as_deref(), Some("C000001"));
        assert_eq!(explicit.view.page, 0);
        drop(explicit);
        let keyword = open(None);
        assert_eq!(keyword.view.applied_keyword.as_deref(), Some("C000001"));
        drop(keyword);
        std::fs::write(session.join("view-v1.json"), "broken").unwrap();
        assert_eq!(
            open(None).view.selected_first.as_deref(),
            Some("Capacitors")
        );
    }

    #[test]
    fn rapid_category_changes_keep_last_rows_and_only_publish_latest_query() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catalog.db");
        initialize_empty_catalog(&path).unwrap();
        insert_catalog_row(&path, &sample_part()).unwrap();
        let mut resistor = sample_part();
        resistor.lcsc = "C25804".into();
        resistor.first_category = "Resistors".into();
        resistor.second_category = "Chip Resistor - Surface Mount".into();
        insert_catalog_row(&path, &resistor).unwrap();
        let ctx = egui::Context::default();
        crate::install_noto_sans_cjk(&ctx);
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut app = PickerApp::new(
            &cc,
            Args {
                catalog: Some(path),
                data_dir: Some(dir.path().to_owned()),
                offline: true,
                category: None,
                keyword: None,
                renderer: crate::RendererChoice::Glow,
            },
        );
        let mut frame = eframe::Frame::_new_kittest();
        let mut render = |app: &mut PickerApp, events| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(1024.0, 720.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| eframe::App::update(app, ctx, &mut frame),
            );
        };
        let settle = |app: &mut PickerApp| {
            let start = std::time::Instant::now();
            while app.catalog_loading || app.loading {
                app.poll_worker();
                assert!(start.elapsed() < Duration::from_secs(5));
                thread::sleep(Duration::from_millis(1));
            }
            assert!(app.last_error.is_none(), "{:?}", app.last_error);
        };
        settle(&mut app);
        render(&mut app, vec![]);
        let pos = egui::pos2(56.0, 147.0);
        for pressed in [true, false] {
            render(
                &mut app,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
        assert_eq!(app.view.selected_first.as_deref(), Some("Resistors"));
        for _ in 0..20 {
            app.select_category("Capacitors".into(), None);
            app.select_category("Resistors".into(), None);
            assert_eq!(app.result.as_ref().unwrap().rows[0].lcsc, "C14663");
        }
        let next = app.next_request_id;
        app.select_category("Resistors".into(), None);
        assert_eq!(app.next_request_id, next);
        settle(&mut app);
        assert_eq!(app.result.as_ref().unwrap().rows[0].lcsc, "C25804");
        app.select_category("Resistors".into(), None);
        assert_eq!(app.next_request_id, next);
    }

    #[test]
    fn pending_searches_coalesce_and_shutdown_takes_priority() {
        let (tx, rx) = mpsc::channel();
        let search = |request_id| WorkerRequest::Search {
            request_id,
            query: SearchQuery::default(),
            facet_query: SearchQuery::default(),
        };
        tx.send(search(2)).unwrap();
        tx.send(search(3)).unwrap();
        assert!(matches!(
            latest_request(search(1), &rx),
            WorkerRequest::Search { request_id: 3, .. }
        ));
        tx.send(WorkerRequest::Shutdown).unwrap();
        tx.send(search(5)).unwrap();
        assert!(matches!(
            latest_request(search(4), &rx),
            WorkerRequest::Shutdown
        ));
    }

    #[test]
    fn long_fields_do_not_move_columns_or_resize_rows() {
        let ctx = egui::Context::default();
        crate::install_noto_sans_cjk(&ctx);
        let mut long = sample_part();
        long.mpn = "型号-0603".repeat(40);
        long.manufacturer = "中文品牌".repeat(50);
        long.description = "10kΩ 100nF ±1% ".repeat(60);
        long.datasheet.clear();
        for width in [636.0, 784.0, 1040.0, 1600.0] {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(width, 400.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let columns = Columns::new(ui.max_rect(), 1.0);
                            let cells = [
                                columns.model_text(),
                                columns.brand,
                                columns.code,
                                columns.price,
                                columns.stock,
                                columns.actions,
                            ];
                            for pair in cells.windows(2) {
                                assert!(pair[0].width() > 0.0 && pair[0].right() <= pair[1].left());
                            }
                            assert!(columns.actions.right() <= width);
                            for (part, ready) in
                                [(&sample_part(), true), (&long, false), (&long, true)]
                            {
                                let top = ui.cursor().top();
                                let layout = RowLayout::new(ROW_HEIGHT, true, false);
                                draw_product_row(ui, part, ready, false, &layout, None);
                                assert_eq!(ui.cursor().top() - top, ROW_HEIGHT);
                                assert_eq!(ui.available_width(), width);
                            }
                        });
                },
            );
        }
    }

    #[test]
    #[ignore = "requires LCSC_BENCH_CATALOG"]
    fn full_catalog_search_matrix() {
        use std::time::Instant;
        let path = PathBuf::from(std::env::var_os("LCSC_BENCH_CATALOG").unwrap());
        let (tx, rx) = mpsc::channel();
        let (reply, read) = mpsc::channel();
        let start = Instant::now();
        let worker = thread::spawn(move || {
            worker_main(
                path,
                std::env::var_os("LCSC_BENCH_CACHE").map(PathBuf::from),
                rx,
                reply,
                egui::Context::default(),
            )
        });
        let timeout = Duration::from_secs(120);
        let WorkerResponse::Opened { counts, .. } = read.recv_timeout(timeout).unwrap() else {
            panic!("open failed")
        };
        println!(
            "{} parts, index {:?}",
            counts.iter().map(|c| c.count).sum::<u64>(),
            start.elapsed()
        );
        let stock = SearchQuery {
            sort: SortBy::StockDesc,
            limit: 10,
            ..Default::default()
        };
        let caps = SearchQuery {
            first_category: Some("Capacitors".into()),
            ..stock.clone()
        };
        let mixed = SearchQuery {
            packages: vec!["0402".into(), "0603".into()],
            manufacturers: vec!["YAGEO".into(), "Samsung Electro-Mechanics".into()],
            library_types: vec![LibraryType::Extended],
            in_stock_only: true,
            min_price: Some(0.001),
            max_price: Some(0.08),
            ..caps.clone()
        };
        let keyword = |s: &str| SearchQuery {
            keyword: Some(s.to_owned()),
            ..stock.clone()
        };
        let queries = [
            ("fts", keyword("0603 10k")),
            ("broad", keyword("0603")),
            ("exact", keyword("C25804")),
            (
                "price-up",
                SearchQuery {
                    sort: SortBy::PriceAsc,
                    ..caps.clone()
                },
            ),
            (
                "price-down",
                SearchQuery {
                    sort: SortBy::PriceDesc,
                    ..caps.clone()
                },
            ),
            ("filtered", mixed.clone()),
            (
                "filtered-price",
                SearchQuery {
                    sort: SortBy::PriceAsc,
                    ..mixed.clone()
                },
            ),
            (
                "fts-price",
                SearchQuery {
                    sort: SortBy::PriceDesc,
                    ..keyword("0603")
                },
            ),
            (
                "page",
                SearchQuery {
                    sort: SortBy::PriceAsc,
                    offset: 10,
                    ..caps
                },
            ),
            ("short", keyword("1%")),
            ("mixed-short", keyword("0603 1%")),
        ];
        let mut timings = Vec::new();
        let mut first_pass = Vec::new();
        for round in 0..20 {
            for (id, (name, query)) in queries.iter().cloned().enumerate() {
                let facet_query = SearchQuery {
                    limit: 500,
                    offset: 0,
                    sort: SortBy::StockDesc,
                    packages: vec![],
                    manufacturers: vec![],
                    ..query.clone()
                };
                let now = Instant::now();
                tx.send(WorkerRequest::Search {
                    request_id: id as u64,
                    query: query.clone(),
                    facet_query,
                })
                .unwrap();
                let WorkerResponse::SearchCompleted { result, facets, .. } =
                    read.recv_timeout(timeout).unwrap()
                else {
                    panic!("failed {name}")
                };
                let elapsed = now.elapsed().as_secs_f64() * 1000.0;
                timings.push(elapsed);
                if round == 0 {
                    println!(
                        "{name} {:.2}ms {} {} brands={} {}",
                        elapsed,
                        result.backend,
                        result.total,
                        facets.brands.len(),
                        result
                            .rows
                            .iter()
                            .map(|p| p.lcsc.as_str())
                            .collect::<Vec<_>>()
                            .join(",")
                    );
                    first_pass.push(result.clone());
                } else {
                    assert_eq!(first_pass[id], result);
                }
                assert_eq!(result.limit, query.limit);
                assert_eq!(result.offset, query.offset);
                assert!(!result.rows.is_empty());
            }
        }
        timings.sort_by(f64::total_cmp);
        println!(
            "{} queries p50={:.2}ms p95={:.2}ms max={:.2}ms",
            timings.len(),
            timings[timings.len() / 2 - 1],
            timings[(timings.len() * 95).div_ceil(100) - 1],
            timings.last().unwrap()
        );
        tx.send(WorkerRequest::Shutdown).unwrap();
        worker.join().unwrap();
    }

    #[test]
    #[ignore = "set LCSC_BENCH_CATALOG to a local full snapshot"]
    fn full_catalog_worker_timings() {
        let path = PathBuf::from(std::env::var_os("LCSC_BENCH_CATALOG").unwrap());
        let (tx, rx) = mpsc::channel();
        let (reply, read) = mpsc::channel();
        let start = std::time::Instant::now();
        let worker = thread::spawn(move || {
            worker_main(
                path,
                std::env::var_os("LCSC_BENCH_CACHE").map(PathBuf::from),
                rx,
                reply,
                egui::Context::default(),
            )
        });
        let WorkerResponse::Opened { counts, .. } =
            read.recv_timeout(Duration::from_secs(60)).unwrap()
        else {
            panic!("open failed")
        };
        println!(
            "{} parts, index {:?}",
            counts.iter().map(|c| c.count).sum::<u64>(),
            start.elapsed()
        );
        let mut first = None;
        for (id, (category, offset)) in [
            ("Capacitors", 0),
            ("Resistors", 0),
            ("Capacitors", 0),
            ("Capacitors", 10),
        ]
        .into_iter()
        .enumerate()
        {
            let query = SearchQuery {
                first_category: Some(category.into()),
                sort: SortBy::StockDesc,
                limit: 10,
                offset,
                ..Default::default()
            };
            let start = std::time::Instant::now();
            tx.send(WorkerRequest::Search {
                request_id: id as u64,
                query: query.clone(),
                facet_query: SearchQuery {
                    limit: 500,
                    offset: 0,
                    ..query
                },
            })
            .unwrap();
            let WorkerResponse::SearchCompleted { result, facets, .. } =
                read.recv_timeout(Duration::from_secs(30)).unwrap()
            else {
                panic!("search failed")
            };
            println!(
                "{category} offset={offset} total={} first={} {:?}",
                result.total,
                result.rows[0].lcsc,
                start.elapsed()
            );
            assert_eq!(result.rows.len(), 10);
            assert_eq!(result.limit, 10);
            assert_eq!(result.offset, offset);
            assert!(result.rows.iter().all(|p| p.first_category == category));
            assert_eq!(result.backend, "category-index");
            if id == 0 {
                first = Some((result, facets.brands));
            } else if id == 2 {
                assert_eq!(first, Some((result, facets.brands)));
            }
        }
        tx.send(WorkerRequest::Shutdown).unwrap();
        worker.join().unwrap();
    }

    #[test]
    fn worker_owns_database_and_returns_search_results_through_channel() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catalog.db");
        initialize_empty_catalog(&path).unwrap();
        insert_catalog_row(&path, &sample_part()).unwrap();
        write_meta(
            &path,
            &CatalogMeta {
                filename: "catalog.db".into(),
                size: 1,
                partcount: 1,
                date: "2026-12-18".into(),
                last_update: "test".into(),
            },
        )
        .unwrap();

        let (request_tx, request_rx) = mpsc::channel();
        let (response_tx, response_rx) = mpsc::channel();
        let ctx = egui::Context::default();
        let handle = thread::spawn(move || worker_main(path, None, request_rx, response_tx, ctx));

        match response_rx.recv_timeout(Duration::from_secs(3)).unwrap() {
            WorkerResponse::Opened { counts, .. } => {
                assert_eq!(counts.len(), 1);
                assert_eq!(counts[0].first, "Capacitors");
            }
            _ => panic!("expected Opened"),
        }
        let query = SearchQuery {
            first_category: Some("Capacitors".into()),
            sort: SortBy::StockDesc,
            limit: 10,
            offset: 0,
            ..Default::default()
        };
        request_tx
            .send(WorkerRequest::Search {
                request_id: 7,
                query: query.clone(),
                facet_query: SearchQuery {
                    limit: 500,
                    ..query
                },
            })
            .unwrap();
        match response_rx.recv_timeout(Duration::from_secs(3)).unwrap() {
            WorkerResponse::SearchCompleted {
                request_id,
                result,
                facets,
            } => {
                assert_eq!(request_id, 7);
                assert_eq!(result.total, 1);
                assert_eq!(result.rows.len(), 1);
                assert_eq!(result.rows[0].lcsc, "C14663");
                assert_eq!(result.backend, "category-index");
                assert_eq!(facets.brands, vec!["YAGEO"]);
                assert!(facets.capacitances.contains(&"100nF".to_owned()));
            }
            _ => panic!("expected SearchCompleted"),
        }
        request_tx.send(WorkerRequest::Shutdown).unwrap();
        handle.join().unwrap();
    }

    #[test]
    fn extracted_facet_values_are_real_description_tokens() {
        assert_eq!(
            extract_capacitance("100nF 50V X7R ±10% 0603"),
            Some("100nF".into())
        );
        assert_eq!(
            extract_tolerance("100nF 50V X7R ±10% 0603"),
            Some("±10%".into())
        );
        assert_eq!(extract_capacitance("Resistor 10kΩ 75V"), None);
        assert_eq!(extract_tolerance("Resistor ±100ppm/℃"), None);
    }

    fn hover_fixture(dir: &tempfile::TempDir, ctx: &egui::Context, offline: bool) -> PickerApp {
        let path = dir.path().join("catalog.db");
        initialize_empty_catalog(&path).unwrap();
        insert_catalog_row(&path, &sample_part()).unwrap();
        crate::install_noto_sans_cjk(ctx);
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        PickerApp::new(
            &cc,
            Args {
                catalog: Some(path),
                data_dir: Some(dir.path().to_owned()),
                offline,
                category: None,
                keyword: None,
                renderer: crate::RendererChoice::Glow,
            },
        )
    }

    fn render_hover_frame(
        ctx: &egui::Context,
        frame: &mut eframe::Frame,
        app: &mut PickerApp,
        events: Vec<egui::Event>,
    ) {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(1280.0, 780.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| eframe::App::update(app, ctx, frame),
        );
    }

    fn settle_app(app: &mut PickerApp) {
        let start = std::time::Instant::now();
        while app.catalog_loading || app.loading {
            app.poll_worker();
            assert!(start.elapsed() < Duration::from_secs(5));
            thread::sleep(Duration::from_millis(1));
        }
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
    }

    /// Move the pointer across the thumbnail column until the real hover
    /// hit-test reports a thumbnail under the cursor.
    fn hover_a_thumbnail(
        ctx: &egui::Context,
        frame: &mut eframe::Frame,
        app: &mut PickerApp,
    ) -> egui::Pos2 {
        for y in (180..420).step_by(3) {
            let pos = egui::pos2(257.0, y as f32);
            render_hover_frame(ctx, frame, app, vec![egui::Event::PointerMoved(pos)]);
            if app.preview.test_is_hovering() {
                let anchor = app
                    .preview
                    .test_anchor()
                    .expect("hover must carry its thumbnail rect");
                assert!(anchor.contains(pos), "pointer {pos:?} not in {anchor:?}");
                return pos;
            }
        }
        panic!(
            "no thumbnail responded to hover; last stage={}",
            app.preview.test_stage()
        );
    }

    #[test]
    fn hovering_thumbnail_shows_offline_notice_and_leaving_clears_popup() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut app = hover_fixture(&dir, &ctx, true);
        let mut frame = eframe::Frame::_new_kittest();
        settle_app(&mut app);
        render_hover_frame(&ctx, &mut frame, &mut app, vec![]);
        let pos = hover_a_thumbnail(&ctx, &mut frame, &mut app);
        assert!(!app.preview.test_is_showing());

        let start = std::time::Instant::now();
        while !app.preview.test_is_showing() && start.elapsed() < Duration::from_secs(2) {
            thread::sleep(Duration::from_millis(15));
            render_hover_frame(
                &ctx,
                &mut frame,
                &mut app,
                vec![egui::Event::PointerMoved(pos)],
            );
        }
        assert_eq!(app.preview.test_stage(), "offline");
        // The popup is painted in this frame without panicking, and no
        // texture was uploaded because offline mode never hits the network.
        assert!(!app.preview.test_has_texture());

        render_hover_frame(
            &ctx,
            &mut frame,
            &mut app,
            vec![egui::Event::PointerMoved(egui::pos2(900.0, 30.0))],
        );
        assert!(!app.preview.test_is_hovering());
        assert!(!app.preview.test_is_showing());
        assert!(!app.preview.test_has_texture());
    }

    #[test]
    #[ignore = "requires live LCSC detail/image endpoints"]
    fn live_hover_preview_shows_real_photo_and_releases_it_on_leave() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut app = hover_fixture(&dir, &ctx, false);
        let mut frame = eframe::Frame::_new_kittest();
        settle_app(&mut app);
        render_hover_frame(&ctx, &mut frame, &mut app, vec![]);
        let pos = hover_a_thumbnail(&ctx, &mut frame, &mut app);
        let start = std::time::Instant::now();
        while !matches!(app.preview.test_stage(), "ready" | "failed")
            && start.elapsed() < Duration::from_secs(20)
        {
            thread::sleep(Duration::from_millis(25));
            render_hover_frame(
                &ctx,
                &mut frame,
                &mut app,
                vec![egui::Event::PointerMoved(pos)],
            );
        }
        assert_eq!(
            app.preview.test_stage(),
            "ready",
            "live preview did not decode a photo"
        );
        assert!(app.preview.test_has_texture());
        // Render the card with the real texture for one frame.
        render_hover_frame(
            &ctx,
            &mut frame,
            &mut app,
            vec![egui::Event::PointerMoved(pos)],
        );
        assert!(app.preview.test_has_texture());
        // Moving off the thumbnail must drop the texture immediately and
        // never keep the photo around as a cache.
        render_hover_frame(
            &ctx,
            &mut frame,
            &mut app,
            vec![egui::Event::PointerMoved(egui::pos2(900.0, 30.0))],
        );
        assert!(!app.preview.test_is_hovering());
        assert!(!app.preview.test_is_showing());
        assert!(!app.preview.test_has_texture());
    }

    #[test]
    fn row_layout_scales_fonts_columns_and_thumb_with_height() {
        let base = RowLayout::new(ROW_HEIGHT, true, true);
        assert_eq!(base.row_height, 62.0);
        assert!((base.vpad - 8.0).abs() < 0.02);
        assert!((base.font_scale - 1.0).abs() < 0.001);
        assert!((base.col_scale - 1.0).abs() < 0.001);
        assert!((base.thumb_side - 42.0).abs() < 0.001);
        assert!((base.line_size() - 13.0).abs() < 0.01);
        assert!(base.photo);

        let tall = RowLayout::new(104.0, true, false);
        assert_eq!(tall.row_height, 104.0);
        assert!(tall.font_scale > 1.4);
        assert!(tall.col_scale > 1.2);
        assert!(tall.thumb_side > 75.0);
        assert!(tall.line_size() > 18.0);

        // Adaptive off: typography and columns keep their baseline sizes,
        // while the row height and thumbnail slot still follow the slider.
        let fixed = RowLayout::new(104.0, false, false);
        assert_eq!(fixed.font_scale, 1.0);
        assert_eq!(fixed.col_scale, 1.0);
        assert!((fixed.line_size() - 13.0).abs() < 0.001);
        assert!(fixed.thumb_side > 75.0);

        // Out-of-range or non-finite heights are clamped safely.
        assert_eq!(RowLayout::new(1.0, true, false).row_height, MIN_ROW_HEIGHT);
        assert_eq!(
            RowLayout::new(999.0, true, false).row_height,
            MAX_ROW_HEIGHT
        );
        assert_eq!(RowLayout::new(f32::NAN, true, false).row_height, ROW_HEIGHT);
        assert!(RowLayout::new(MIN_ROW_HEIGHT, true, false).thumb_side >= 28.0);
    }

    #[test]
    fn legacy_view_files_receive_display_defaults_and_clamp_row_height() {
        let dir = tempfile::tempdir().unwrap();
        let session = dir.path().join("session");
        std::fs::create_dir_all(&session).unwrap();
        let fresh = ViewState::fresh(&Args {
            catalog: None,
            data_dir: None,
            offline: true,
            category: None,
            keyword: None,
            renderer: crate::RendererChoice::Glow,
        });
        fresh.save(&session).unwrap();
        let path = session.join("view-v1.json");
        let mut value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for key in ["thumbnail_mode", "row_height", "adaptive_font"] {
            value.as_object_mut().unwrap().remove(key);
        }
        std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        let legacy = ViewState::load(&session).expect("legacy view must load");
        assert_eq!(legacy.thumbnail_mode, ThumbnailMode::Simple);
        assert_eq!(legacy.row_height, ROW_HEIGHT);
        assert!(legacy.adaptive_font);

        let mut tall = value.clone();
        tall["row_height"] = serde_json::json!(999.0);
        std::fs::write(&path, serde_json::to_vec(&tall).unwrap()).unwrap();
        let clamped = ViewState::load(&session).expect("row height must clamp");
        assert_eq!(clamped.row_height, MAX_ROW_HEIGHT);

        let mut corrupt = value;
        corrupt["row_height"] = serde_json::json!("not-a-number");
        std::fs::write(&path, serde_json::to_vec(&corrupt).unwrap()).unwrap();
        assert!(ViewState::load(&session).is_none());
    }

    #[test]
    fn theme_switch_repaints_panels_and_dialogs() {
        fn collect(shape: &egui::Shape, fills: &mut Vec<Color32>) {
            match shape {
                // The header logo has two white 7px tiles in both themes.
                egui::Shape::Rect(r)
                    if r.fill == Palette::ON_SOLID && r.rect.size() == Vec2::splat(7.0) => {}
                egui::Shape::Rect(r) => fills.push(r.fill),
                egui::Shape::Vec(group) => {
                    for item in group {
                        collect(item, fills);
                    }
                }
                _ => {}
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut app = hover_fixture(&dir, &ctx, true);
        let mut frame = eframe::Frame::_new_kittest();
        settle_app(&mut app);
        app.view.custom_titlebar = true;
        app.inspector.open = true;
        app.inspector_part = Some(sample_part());
        app.settings_open = true;
        app.info_dialog = Some(("提示".into(), "测试".into()));
        for (mode, system, dark) in [
            (ThemeMode::Light, egui::Theme::Dark, false),
            (ThemeMode::Dark, egui::Theme::Light, true),
            (ThemeMode::System, egui::Theme::Dark, true),
            (ThemeMode::System, egui::Theme::Light, false),
        ] {
            app.view.theme_mode = mode;
            let mut fills = Vec::new();
            for _ in 0..3 {
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            Vec2::new(1600.0, 920.0),
                        )),
                        system_theme: Some(system),
                        ..Default::default()
                    },
                    |ctx| eframe::App::update(&mut app, ctx, &mut frame),
                );
                fills.clear();
                for shape in output.shapes {
                    collect(&shape.shape, &mut fills);
                }
            }
            let style = ctx.style();
            let v = &style.visuals;
            let c = Palette::from(v);
            assert_eq!(dark, v.dark_mode);
            assert_eq!(style.spacing.interact_size.y, 24.0);
            assert_eq!(
                eframe::App::clear_color(&app, v),
                c.surface.to_normalized_gamma_f32()
            );
            for fill in [c.surface, c.raised, c.inset, c.primary] {
                assert!(fills.contains(&fill), "missing {fill:?}");
            }
            if dark {
                let light = Palette::from(&egui::Visuals::light());
                for fill in [
                    light.surface,
                    light.inset,
                    light.symbol_canvas,
                    light.board_canvas,
                ] {
                    assert!(!fills.contains(&fill), "unexpected {fill:?}");
                }
            }
        }
    }

    #[test]
    fn settings_popup_renders_and_changes_row_layout_live() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut app = hover_fixture(&dir, &ctx, true);
        let mut frame = eframe::Frame::_new_kittest();
        settle_app(&mut app);
        render_hover_frame(&ctx, &mut frame, &mut app, vec![]);
        app.settings_open = true;
        app.settings_anchor = Some(egui::Rect::from_min_size(
            egui::pos2(196.0, 40.0),
            Vec2::new(48.0, 28.0),
        ));
        app.view.row_height = 96.0;
        app.view.adaptive_font = true;
        render_hover_frame(&ctx, &mut frame, &mut app, vec![]);
        let layout = app.row_layout();
        assert_eq!(layout.row_height, 96.0);
        assert!(layout.font_scale > 1.2);
        assert!(layout.col_scale > 1.1);

        // Offline mode must never use the network photo mode.
        app.view.thumbnail_mode = ThumbnailMode::Photo;
        assert!(!app.photo_active());
        assert!(!app.row_layout().photo);
        render_hover_frame(&ctx, &mut frame, &mut app, vec![]);
        assert_eq!(app.thumbs.test_state("C14663"), "missing");

        app.view.thumbnail_mode = ThumbnailMode::Simple;
        app.view.row_height = 56.0;
        app.view.adaptive_font = false;
        render_hover_frame(&ctx, &mut frame, &mut app, vec![]);
        let compact = app.row_layout();
        assert_eq!(compact.row_height, 56.0);
        assert_eq!(compact.font_scale, 1.0);
        assert_eq!(compact.col_scale, 1.0);
        assert!(!compact.photo);
    }

    #[test]
    fn columns_and_rows_stay_disjoint_across_supported_widths_and_heights() {
        for width in [636.0, 784.0, 1040.0, 1280.0, 1600.0] {
            for scale in [0.80, 0.85, 1.0, 1.2, 1.35, 1.40] {
                let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(width, 60.0));
                let c = Columns::new(rect, scale);
                assert!(
                    c.model.right() <= c.brand.left() + 0.01,
                    "model/brand overlap at width={width} scale={scale}: {:?}",
                    (c.model, c.brand)
                );
                assert!(
                    c.brand.right() <= c.code.left() + 0.01,
                    "brand/code overlap at width={width} scale={scale}"
                );
                assert!(
                    c.code.right() <= c.price.left() + 0.01,
                    "code/price overlap at width={width} scale={scale}"
                );
                assert!(
                    c.price.right() <= c.stock.left() + 0.01,
                    "price/stock overlap at width={width} scale={scale}"
                );
                assert!(
                    c.stock.right() <= c.actions.left() + 0.01,
                    "stock/actions overlap at width={width} scale={scale}"
                );
                assert!(
                    c.actions.right() <= width + 0.01,
                    "actions overflow at width={width} scale={scale}"
                );
            }
        }

        let ctx = egui::Context::default();
        crate::install_noto_sans_cjk(&ctx);
        let tall = sample_part();
        for width in [636.0, 1040.0] {
            for height in [MIN_ROW_HEIGHT, 56.0, ROW_HEIGHT, 88.0, MAX_ROW_HEIGHT] {
                for adaptive in [true, false] {
                    let layout = RowLayout::new(height, adaptive, true);
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                Vec2::new(width, 300.0),
                            )),
                            ..Default::default()
                        },
                        |ctx| {
                            egui::CentralPanel::default()
                                .frame(egui::Frame::NONE)
                                .show(ctx, |ui| {
                                    ui.spacing_mut().item_spacing.y = 0.0;
                                    let top = ui.cursor().top();
                                    draw_product_row(ui, &tall, true, false, &layout, None);
                                    assert_eq!(
                                        ui.cursor().top() - top,
                                        layout.row_height,
                                        "row height mismatch at {width}x{height} adaptive={adaptive}"
                                    );
                                });
                        },
                    );
                }
            }
        }
    }

    #[test]
    #[ignore = "requires live LCSC detail/image endpoints"]
    fn live_photo_mode_loads_session_thumbnails_and_keeps_them_across_mode_toggle() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut app = hover_fixture(&dir, &ctx, false);
        let mut frame = eframe::Frame::_new_kittest();
        settle_app(&mut app);
        render_hover_frame(&ctx, &mut frame, &mut app, vec![]);
        // The real inline-photo display mode, triggered exactly as the
        // settings menu does, with adaptive typography at a taller row.
        app.view.thumbnail_mode = ThumbnailMode::Photo;
        app.view.row_height = 88.0;
        app.view.adaptive_font = true;
        render_hover_frame(&ctx, &mut frame, &mut app, vec![]);
        let start = std::time::Instant::now();
        while app.thumbs.test_state("C14663") != "ready"
            && start.elapsed() < Duration::from_secs(25)
        {
            thread::sleep(Duration::from_millis(25));
            render_hover_frame(&ctx, &mut frame, &mut app, vec![]);
        }
        assert_eq!(
            app.thumbs.test_state("C14663"),
            "ready",
            "live inline thumbnail did not load"
        );
        assert!(app.thumbs.texture("C14663").is_some());
        render_hover_frame(&ctx, &mut frame, &mut app, vec![]);
        // Hovering the already-loaded real thumbnail enlarges it immediately
        // from the session image instead of showing a loading card; the
        // higher-resolution preview upgrades in the background.
        let pos = hover_a_thumbnail(&ctx, &mut frame, &mut app);
        thread::sleep(Duration::from_millis(320));
        render_hover_frame(
            &ctx,
            &mut frame,
            &mut app,
            vec![egui::Event::PointerMoved(pos)],
        );
        assert_eq!(
            app.preview.test_stage(),
            "inline",
            "cached real thumbnail should enlarge without waiting for network"
        );
        render_hover_frame(
            &ctx,
            &mut frame,
            &mut app,
            vec![egui::Event::PointerMoved(egui::pos2(900.0, 30.0))],
        );
        assert!(!app.preview.test_is_showing());
        // Session-only cache: switching back to simple icons retains the
        // decoded thumbnail in memory without any disk persistence.
        app.view.thumbnail_mode = ThumbnailMode::Simple;
        render_hover_frame(&ctx, &mut frame, &mut app, vec![]);
        assert_eq!(app.thumbs.test_state("C14663"), "ready");
        app.view.thumbnail_mode = ThumbnailMode::Photo;
        render_hover_frame(&ctx, &mut frame, &mut app, vec![]);
        assert_eq!(app.thumbs.test_state("C14663"), "ready");
        assert!(app.thumbs.texture("C14663").is_some());
    }
}
