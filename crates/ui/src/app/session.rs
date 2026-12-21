use super::*;
use std::hash::{Hash, Hasher};
use std::path::Path;

pub(super) fn session_dir(root: &Path, catalog: &Path) -> PathBuf {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    catalog
        .canonicalize()
        .unwrap_or_else(|_| catalog.to_owned())
        .hash(&mut h);
    root.join("picker").join(format!("{:016x}", h.finish()))
}

// Only user choices and geometry. Rows, URLs, pending actions, and confirmation
// dialogs are never restored from an earlier process.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct ViewState {
    pub filters_open: bool,
    pub category_filter: String,
    pub category_expanded: BTreeSet<String>,
    pub selected_first: Option<String>,
    pub selected_second: Option<String>,
    pub search_input: String,
    pub applied_keyword: Option<String>,
    pub facet_filters: [String; 4],
    pub facet_widths: [f32; 4],
    pub draft_brands: BTreeSet<String>,
    pub draft_packages: BTreeSet<String>,
    pub draft_capacitances: BTreeSet<String>,
    pub draft_tolerances: BTreeSet<String>,
    pub applied_brands: BTreeSet<String>,
    pub applied_packages: BTreeSet<String>,
    pub applied_capacitances: BTreeSet<String>,
    pub applied_tolerances: BTreeSet<String>,
    pub draft_min: String,
    pub draft_max: String,
    pub applied_min: Option<f64>,
    pub applied_max: Option<f64>,
    pub draft_in_stock: bool,
    pub applied_in_stock: bool,
    pub draft_library: Option<LibraryType>,
    pub applied_library: Option<LibraryType>,
    pub sort: UiSort,
    pub page: usize,
    pub page_size: usize,
    #[serde(default)]
    pub thumbnail_mode: ThumbnailMode,
    #[serde(default = "default_row_height")]
    pub row_height: f32,
    #[serde(default = "default_true")]
    pub adaptive_font: bool,
    #[serde(default)]
    pub theme_mode: ThemeMode,
    #[serde(default)]
    pub custom_titlebar: bool,
    pub category_width: f32,
    pub category_y: f32,
    pub results_y: f32,
    pub facet_offsets: [f32; 4],
    pub selected_code: Option<String>,
}

impl ViewState {
    pub fn fresh(args: &Args) -> Self {
        Self {
            filters_open: true,
            category_filter: String::new(),
            category_expanded: BTreeSet::new(),
            selected_first: None,
            selected_second: None,
            search_input: args.keyword.clone().unwrap_or_default(),
            applied_keyword: None,
            facet_filters: std::array::from_fn(|_| String::new()),
            facet_widths: DEFAULT_FACET_WIDTHS,
            draft_brands: BTreeSet::new(),
            draft_packages: BTreeSet::new(),
            draft_capacitances: BTreeSet::new(),
            draft_tolerances: BTreeSet::new(),
            applied_brands: BTreeSet::new(),
            applied_packages: BTreeSet::new(),
            applied_capacitances: BTreeSet::new(),
            applied_tolerances: BTreeSet::new(),
            draft_min: String::new(),
            draft_max: String::new(),
            applied_min: None,
            applied_max: None,
            draft_in_stock: false,
            applied_in_stock: false,
            draft_library: None,
            applied_library: None,
            sort: UiSort::StockDesc,
            page: 0,
            page_size: 10,
            thumbnail_mode: ThumbnailMode::Simple,
            row_height: ROW_HEIGHT,
            adaptive_font: true,
            theme_mode: ThemeMode::System,
            custom_titlebar: false,
            category_width: 212.0,
            category_y: 0.0,
            results_y: 0.0,
            facet_offsets: [0.0; 4],
            selected_code: None,
        }
    }
    pub fn load(dir: &Path) -> Option<Self> {
        let path = dir.join("view-v1.json");
        if path.metadata().ok()?.len() > 256 * 1024 {
            return None;
        }
        let mut view: Self = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        if ![10, 20, 50, 100].contains(&view.page_size)
            || view.page > 10_000_000
            || !view.row_height.is_finite()
            || view.facet_widths.iter().any(|&w| w < 0.169 || w > 0.5)
            || (view.facet_widths.iter().sum::<f32>() - 1.0).abs() > 0.001
        {
            return None;
        }
        view.row_height = view.row_height.clamp(MIN_ROW_HEIGHT, MAX_ROW_HEIGHT);
        view.category_width = view.category_width.clamp(160.0, 360.0);
        view.results_y = view
            .results_y
            .clamp(0.0, view.row_height * view.page_size as f32);
        view.category_y = view.category_y.clamp(0.0, 1_000_000.0);
        for y in &mut view.facet_offsets {
            *y = y.clamp(0.0, 10000.0);
        }
        Some(view)
    }
    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(&serde_json::to_vec(self)?)?;
        tmp.persist(dir.join("view-v1.json")).map_err(|e| e.error)?;
        Ok(())
    }
}

fn default_row_height() -> f32 {
    ROW_HEIGHT
}

fn default_true() -> bool {
    true
}
