use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{anyhow, bail, Context, Result};
use chrono::{Duration as ChronoDuration, Utc};
use clap::{Args, Parser, Subcommand, ValueEnum};
use lcsc_api_client::{parse_easyeda_document_json, ApiClient, ReqwestTransport};
use lcsc_assets_convert::{
    build_footprint, build_symbol, emit_footprint_with_model, parse_footprint_document,
    parse_symbol_document, AssetFields,
    ProjectAssets,
};
use lcsc_catalog::{
    assemble_and_validate, initialize_empty_catalog, install_candidate, library_option,
    plan_update, CacheDb, CatalogDb, HttpUpdateSource, SearchQuery, SortBy, UpdatePlan,
};
use lcsc_domain::{
    canonical_symbol_reference, normalize_lcsc, AssetKind, AssetMatch, ComponentDetail, Confidence,
    DataOrigin, DetailEnvelope, EasyEdaDocument, LibraryType, MatchCandidate, MatchStatus,
    SymbolContext, PRODUCT_VERSION,
};
use lcsc_kicad_index::{build_index, IndexOptions, KicadLibraryIndex};
use serde::{Deserialize, Serialize};

/// Opt-in phase timings (`LCSC_CLI_TIMING=1`), printed to stderr so JSON
/// output on stdout stays machine-readable.
fn timing(label: &str, started: Instant) {
    if std::env::var_os("LCSC_CLI_TIMING").is_some() {
        eprintln!(
            "TIMING {label} {:.1}ms",
            started.elapsed().as_secs_f64() * 1000.0
        );
    }
}

#[derive(Debug, Parser)]
#[command(name = "lcsc-picker", version = PRODUCT_VERSION, about = "LCSC/JLC component picker core (M1 developer CLI)")]
struct Cli {
    /// User data directory (catalog, cache, index, resolutions).
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,
    /// Do not perform network requests.
    #[arg(long, global = true)]
    offline: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Private, sequential toolbar pipe. Never accepts arbitrary CLI operations.
    #[command(hide = true)]
    MatchWorker,
    /// Create the data directory, caches, and optionally an empty FTS5 catalog.
    Init {
        #[arg(long)]
        empty: bool,
        #[arg(long)]
        force: bool,
    },
    /// Update a catalog tier from the public upstream distribution.
    CatalogUpdate {
        #[arg(long, default_value = "current-parts")]
        library: String,
        #[arg(long)]
        base_url: Option<String>,
    },
    /// Search the local FTS5 catalog.
    Search(SearchArgs),
    /// Fetch or read a cached live component detail.
    Detail {
        lcsc: String,
        #[arg(long)]
        refresh: bool,
        #[arg(long, default_value_t = 24)]
        ttl_hours: i64,
        #[arg(long)]
        json: bool,
    },
    /// Build/refresh the read-only native KiCad library index.
    IndexKicad {
        kicad_root: PathBuf,
        #[arg(long)]
        symbol_libs: Option<String>,
        #[arg(long)]
        footprint_libs: Option<String>,
        #[arg(long)]
        models: bool,
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Resolve targets and rank native KiCad symbol/footprint candidates.
    Match {
        lcsc: String,
        #[arg(long)]
        symbol_uuid: Option<String>,
        #[arg(long)]
        footprint_uuid: Option<String>,
        #[arg(long)]
        symbol_doc: Option<PathBuf>,
        #[arg(long)]
        footprint_doc: Option<PathBuf>,
        #[arg(long)]
        designator: Option<String>,
        #[arg(long)]
        package_hint: Option<String>,
        /// Catalog first-level category (category-based native symbol selection).
        #[arg(long)]
        category: Option<String>,
        /// Catalog second-level category (for example Operational Amplifier).
        #[arg(long)]
        subcategory: Option<String>,
        /// Manufacturer part number used as polarity evidence.
        #[arg(long)]
        mpn: Option<String>,
        /// Catalog description used as polarity/type evidence.
        #[arg(long)]
        description: Option<String>,
        #[arg(long, default_value_t = 6)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// Manually search native KiCad symbols or footprints.
    ManualSearch {
        #[arg(long, value_enum)]
        kind: KindArg,
        query: String,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Bind a manually selected native KiCad asset to an LCSC code.
    Bind {
        lcsc: String,
        #[arg(long, value_enum)]
        kind: KindArg,
        /// Native reference in Library:AssetName form.
        reference: String,
    },
    /// Remove a persisted manual binding.
    Unbind {
        lcsc: String,
        #[arg(long, value_enum)]
        kind: KindArg,
    },
    /// Download/convert an LCEDA document only after native matching has been
    /// exhausted or explicitly declined by the user.
    Fallback {
        lcsc: String,
        #[arg(long, value_enum)]
        kind: KindArg,
        #[arg(long)]
        doc_file: Option<PathBuf>,
        #[arg(long)]
        project_dir: Option<PathBuf>,
        /// Explicitly decline all native candidates for this asset.
        #[arg(long)]
        decline_native: bool,
        /// Fetch and archive EasyEDA 3D model (.step/.wrl) into project 3dmodels/
        /// and link it inside the generated .kicad_mod (non-blocking if unavailable).
        #[arg(long)]
        with_3d: bool,
    },
    /// Show persisted native bindings.
    Mappings,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum KindArg {
    Symbol,
    Footprint,
    Model3d,
}

impl From<KindArg> for AssetKind {
    fn from(value: KindArg) -> Self {
        match value {
            KindArg::Symbol => AssetKind::Symbol,
            KindArg::Footprint => AssetKind::Footprint,
            KindArg::Model3d => AssetKind::Model3d,
        }
    }
}

#[derive(Debug, Args)]
struct SearchArgs {
    keyword: Option<String>,
    #[arg(long)]
    first_category: Option<String>,
    #[arg(long)]
    second_category: Option<String>,
    #[arg(long)]
    package: Option<String>,
    /// Comma separated: basic,preferred,extended.
    #[arg(long)]
    library: Option<String>,
    #[arg(long)]
    in_stock: bool,
    #[arg(long)]
    min_price: Option<f64>,
    #[arg(long)]
    max_price: Option<f64>,
    #[arg(long, value_enum, default_value_t = SortArg::Relevance)]
    sort: SortArg,
    #[arg(long, default_value_t = 20)]
    limit: usize,
    #[arg(long, default_value_t = 0)]
    offset: usize,
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum SortArg {
    Relevance,
    Stock,
    PriceAsc,
    PriceDesc,
}

impl From<SortArg> for SortBy {
    fn from(value: SortArg) -> Self {
        match value {
            SortArg::Relevance => SortBy::Relevance,
            SortArg::Stock => SortBy::StockDesc,
            SortArg::PriceAsc => SortBy::PriceAsc,
            SortArg::PriceDesc => SortBy::PriceDesc,
        }
    }
}

/// Bumped when matching rules change in a way that must invalidate saved
/// verdicts (for example a tie-breaking/candidate-ranking fix).
const RESOLUTION_STATE_VERSION: u32 = 3;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ResolutionState {
    lcsc: String,
    updated_at: String,
    /// Older files omit this field; they are recomputed rather than trusted.
    #[serde(default)]
    resolver_version: u32,
    index_loaded: bool,
    package_hint: String,
    symbol_doc_uuid: Option<String>,
    footprint_doc_uuid: Option<String>,
    symbol_checked: bool,
    footprint_checked: bool,
    symbol: AssetMatch,
    footprint: AssetMatch,
}

impl ResolutionState {
    fn asset_mut(&mut self, kind: AssetKind) -> &mut AssetMatch {
        match kind {
            AssetKind::Symbol => &mut self.symbol,
            _ => &mut self.footprint,
        }
    }
    fn checked(&self, kind: AssetKind) -> bool {
        match kind {
            AssetKind::Symbol => self.symbol_checked,
            _ => self.footprint_checked,
        }
    }
    fn doc_uuid(&self, kind: AssetKind) -> Option<String> {
        match kind {
            AssetKind::Symbol => self.symbol_doc_uuid.clone(),
            _ => self.footprint_doc_uuid.clone(),
        }
    }
}

struct AppPaths {
    root: PathBuf,
}

impl AppPaths {
    fn new(root: PathBuf) -> Self {
        Self { root }
    }
    fn catalog(&self) -> PathBuf {
        self.root.join("catalog.db")
    }
    fn cache(&self) -> PathBuf {
        self.root.join("cache.db")
    }
    fn index(&self) -> PathBuf {
        self.root.join("kicad-index.json")
    }
    fn resolutions(&self) -> PathBuf {
        self.root.join("resolutions")
    }
    fn ensure(&self) -> Result<()> {
        fs::create_dir_all(self.root.as_path())?;
        fs::create_dir_all(self.resolutions())?;
        CacheDb::open(self.cache())?;
        Ok(())
    }
}

fn default_data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("lcsc-picker")
        .join("dev-data")
}

fn build_api(offline: bool) -> Result<ApiClient<ReqwestTransport>> {
    let transport = ReqwestTransport::production().map_err(|error| anyhow!(error))?;
    let mut client = ApiClient::new(transport);
    client.set_offline(offline);
    Ok(client)
}

fn main() {
    if let Err(error) = run() {
        eprintln!("错误：{error:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let paths = AppPaths::new(cli.data_dir.clone().unwrap_or_else(default_data_dir));
    dispatch(cli, paths, &mut MatchSession::default())
}

#[derive(Default)]
struct MatchSession {
    index: Option<KicadLibraryIndex>,
    stamp: Option<(std::time::SystemTime, u64)>,
    api: Option<ApiClient<ReqwestTransport>>,
    worker: bool,
}

fn match_worker(paths: &AppPaths, offline: bool) -> Result<()> {
    use std::io::{BufRead, Write};
    let mut session = MatchSession {
        worker: true,
        ..Default::default()
    };
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        let result = (|| -> Result<()> {
            let args: Vec<String> = serde_json::from_str(&line)?;
            let mut cli = Cli::try_parse_from(std::iter::once("picker".to_owned()).chain(args))?;
            if cli.data_dir.is_some() || !matches!(cli.command, Command::Match { json: true, .. }) {
                bail!("仅支持 match --json");
            }
            cli.offline |= offline;
            dispatch(cli, AppPaths::new(paths.root.clone()), &mut session)
        })();
        if let Err(e) = result {
            println!("{}", serde_json::json!({"error":format!("{e:#}")}));
        }
        std::io::stdout().flush()?;
    }
    Ok(())
}

fn dispatch(cli: Cli, paths: AppPaths, session: &mut MatchSession) -> Result<()> {
    match cli.command {
        Command::MatchWorker => match_worker(&paths, cli.offline),
        Command::Init { empty, force } => cmd_init(&paths, empty, force),
        Command::CatalogUpdate { library, base_url } => {
            cmd_catalog_update(&paths, &library, base_url.as_deref())
        }
        Command::Search(args) => cmd_search(&paths, args),
        Command::Detail {
            lcsc,
            refresh,
            ttl_hours,
            json,
        } => cmd_detail(&paths, &lcsc, refresh, ttl_hours, cli.offline, json),
        Command::IndexKicad {
            kicad_root,
            symbol_libs,
            footprint_libs,
            models,
            output,
        } => cmd_index_kicad(
            &paths,
            &kicad_root,
            symbol_libs,
            footprint_libs,
            models,
            output,
        ),
        Command::Match {
            lcsc,
            symbol_uuid,
            footprint_uuid,
            symbol_doc,
            footprint_doc,
            designator,
            package_hint,
            category,
            subcategory,
            mpn,
            description,
            limit,
            json,
        } => cmd_match(
            &paths,
            session,
            cli.offline,
            &lcsc,
            symbol_uuid,
            footprint_uuid,
            symbol_doc.as_deref(),
            footprint_doc.as_deref(),
            designator,
            package_hint,
            category.as_deref(),
            subcategory.as_deref(),
            mpn.as_deref(),
            description.as_deref(),
            limit,
            json,
        ),
        Command::ManualSearch { kind, query, limit } => {
            cmd_manual_search(&paths, kind.into(), &query, limit)
        }
        Command::Bind {
            lcsc,
            kind,
            reference,
        } => cmd_bind(&paths, &lcsc, kind.into(), &reference),
        Command::Unbind { lcsc, kind } => cmd_unbind(&paths, &lcsc, kind.into()),
        Command::Fallback {
            lcsc,
            kind,
            doc_file,
            project_dir,
            decline_native,
            with_3d,
        } => cmd_fallback(
            &paths,
            cli.offline,
            &lcsc,
            kind.into(),
            doc_file.as_deref(),
            project_dir.as_deref(),
            decline_native,
            with_3d,
        ),
        Command::Mappings => cmd_mappings(&paths),
    }
}

fn cmd_init(paths: &AppPaths, empty: bool, force: bool) -> Result<()> {
    paths.ensure()?;
    if empty {
        if paths.catalog().exists() && !force {
            bail!(
                "目录库已存在：{}（需要覆盖请加 --force）",
                paths.catalog().display()
            );
        }
        initialize_empty_catalog(paths.catalog())?;
        eprintln!("已创建空 FTS5 目录库：{}", paths.catalog().display());
    }
    println!("data_dir={}", paths.root.display());
    println!("cache={}", paths.cache().display());
    Ok(())
}

fn cmd_catalog_update(paths: &AppPaths, library: &str, base_url: Option<&str>) -> Result<()> {
    paths.ensure()?;
    let option = library_option(library).ok_or_else(|| {
        anyhow!("未知目录档位 {library}；可选 current-parts, all-parts, basic-preferred, empty")
    })?;
    let source = match base_url {
        Some(base) => HttpUpdateSource::with_base(base)?,
        None => HttpUpdateSource::production()?,
    };
    let layout = source.sentinel(option)?;
    let plan: UpdatePlan = plan_update(option, layout.expected_chunks);
    println!("计划：{}（{} 个分块）", plan.db_name, plan.chunk_count);
    println!("{}", plan.reason);
    let staging = paths.root.join("updates").join(option.id);
    let mut progress = |index: u32, total: u32, path: &Path| {
        eprintln!("分块 {index}/{total} 已下载：{}", path.display());
    };
    let chunks = source.download_layout(&layout, &staging, &mut progress)?;
    eprintln!("拼接、解压并验证候选目录库…");
    let report = assemble_and_validate(&chunks, &staging)?;
    println!(
        "候选：{} 行，sha256={}",
        report.validation.row_count, report.validation.sha256
    );
    let backup = install_candidate(
        &report.database_path,
        &paths.catalog(),
        &paths.root.join("backups"),
    )?;
    if let Some(backup) = backup {
        println!("旧目录备份：{}", backup.display());
    }
    println!("已原子启用：{}", paths.catalog().display());
    Ok(())
}

fn cmd_search(paths: &AppPaths, args: SearchArgs) -> Result<()> {
    let db = CatalogDb::open_read_only(paths.catalog()).map_err(|error| {
        anyhow!(
            "无法打开本地目录库（{}）。先运行 init --empty 或 catalog-update。",
            error
        )
    })?;
    let library_types = parse_library_types(args.library.as_deref())?;
    let query = SearchQuery {
        keyword: args.keyword.clone(),
        first_category: args.first_category,
        second_category: args.second_category,
        package: args.package,
        packages: Vec::new(),
        manufacturers: Vec::new(),
        library_types,
        in_stock_only: args.in_stock,
        min_price: args.min_price,
        max_price: args.max_price,
        sort: args.sort.into(),
        limit: args.limit,
        offset: args.offset,
    };
    let result = db.search(&query)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }
    println!(
        "命中 {} 条（backend={}，显示 {}..{}）",
        result.total,
        result.backend,
        args.offset,
        args.offset + result.rows.len()
    );
    for part in &result.rows {
        let price = part
            .lowest_price()
            .map(|p| format!("¥{p:.4}"))
            .unwrap_or_else(|| "-".to_owned());
        println!(
            "{:<9} {:<9} {:<22} {:<14} 库存 {:>9}  {:<8} {}",
            part.lcsc,
            part.package,
            truncate(&part.mpn, 22),
            library_name(part.library_type),
            part.stock,
            price,
            truncate(&part.description, 56)
        );
    }
    Ok(())
}

fn parse_library_types(raw: Option<&str>) -> Result<Vec<LibraryType>> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    raw.split(',')
        .map(|token| match token.trim().to_ascii_lowercase().as_str() {
            "basic" => Ok(LibraryType::Basic),
            "preferred" => Ok(LibraryType::Preferred),
            "extended" => Ok(LibraryType::Extended),
            other => bail!("未知库类型 {other}（可选 basic,preferred,extended）"),
        })
        .collect()
}

fn cmd_detail(
    paths: &AppPaths,
    raw_lcsc: &str,
    refresh: bool,
    ttl_hours: i64,
    offline: bool,
    json: bool,
) -> Result<()> {
    paths.ensure()?;
    let lcsc = normalize_lcsc(raw_lcsc)?;
    let cache = CacheDb::open(paths.cache())?;
    let now = Utc::now();
    let ttl = ChronoDuration::hours(ttl_hours.max(0));
    let envelope = if refresh && !offline {
        None
    } else {
        cache.get_detail(&lcsc, ttl, now, offline, offline)?
    };
    let envelope = match envelope {
        Some(envelope) => envelope,
        None if offline => {
            return match cache.get_detail(&lcsc, ttl, now, true, true)? {
                Some(envelope) => {
                    print_detail(&envelope, json)?;
                    Ok(())
                }
                None => bail!("离线模式没有 {lcsc} 的详情缓存"),
            }
        }
        None => {
            let api = build_api(false)?;
            match api.get_detail(&lcsc) {
                Ok(detail) => {
                    let fetched_at = Utc::now();
                    cache.put_detail(&detail, fetched_at)?;
                    DetailEnvelope {
                        detail,
                        fetched_at,
                        origin: DataOrigin::Live,
                    }
                }
                Err(error) => {
                    if let Some(stale) = cache.get_detail(&lcsc, ttl, now, true, false)? {
                        eprintln!(
                            "在线详情失败（{error}），使用缓存数据（抓取时间 {}）",
                            stale.fetched_at
                        );
                        stale
                    } else {
                        return Err(error.into());
                    }
                }
            }
        }
    };
    print_detail(&envelope, json)
}

fn print_detail(envelope: &DetailEnvelope, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(envelope)?);
        return Ok(());
    }
    let d = &envelope.detail;
    let origin = match envelope.origin {
        DataOrigin::Live => "在线",
        DataOrigin::Cache => "缓存",
        DataOrigin::Offline => "离线缓存",
    };
    println!(
        "{}  {}  {}  [{}] 抓取 {}",
        d.lcsc,
        d.mpn,
        d.brand,
        origin,
        envelope.fetched_at.to_rfc3339()
    );
    println!("{}", d.description);
    println!(
        "封装 {} · 库 {} · 位号 {} · 库存 {} · 起订 {:?} · 装配 {:?} · 产品类型 {:?}",
        d.package,
        library_name(d.library_type),
        d.designator,
        d.stock,
        d.least_number,
        d.assembly_process,
        d.component_product_type
    );
    println!("分类：{} / {}", d.first_category, d.second_category);
    for attribute in &d.attributes {
        println!("  {:<28} {}", attribute.name, attribute.value);
    }
    if !d.prices.is_empty() {
        println!("价格阶梯：");
        for price in &d.prices {
            println!(
                "  {:>6}..{:<8} ¥{:.5}",
                price.start,
                price
                    .end
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "∞".into()),
                price.price
            );
        }
    }
    if let Some(url) = &d.datasheet_url {
        println!("数据手册：{url}");
    }
    if let Some(url) = &d.lcsc_url {
        println!("商城链接：{url}");
    }
    Ok(())
}

fn cmd_index_kicad(
    paths: &AppPaths,
    kicad_root: &Path,
    symbol_libs: Option<String>,
    footprint_libs: Option<String>,
    models: bool,
    output: Option<PathBuf>,
) -> Result<()> {
    paths.ensure()?;
    let cache_path = output.unwrap_or_else(|| paths.index());
    let previous = if cache_path.is_file() {
        match KicadLibraryIndex::load(&cache_path) {
            Ok(index) => Some(index),
            Err(error) => {
                eprintln!("忽略不可用索引缓存（{error}），重新构建");
                None
            }
        }
    } else {
        None
    };
    let options = IndexOptions {
        symbol_libraries: split_optional(symbol_libs),
        footprint_libraries: split_optional(footprint_libs),
        include_models: models,
    };
    let (index, stats) = build_index(kicad_root, &options, previous.as_ref())?;
    index.save(&cache_path)?;
    println!(
        "索引完成：symbol={} footprint={} model={} parsed_files={} reused_files={} skipped={}",
        stats.symbols,
        stats.footprints,
        stats.models,
        stats.parsed_files,
        stats.reused_files,
        stats.skipped_files
    );
    println!("cache={}", cache_path.display());
    Ok(())
}

fn split_optional(raw: Option<String>) -> Option<Vec<String>> {
    raw.map(|value| {
        value
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect()
    })
}

#[allow(clippy::too_many_arguments)]
fn cmd_match(
    paths: &AppPaths,
    session: &mut MatchSession,
    offline: bool,
    raw_lcsc: &str,
    symbol_uuid: Option<String>,
    footprint_uuid: Option<String>,
    symbol_doc: Option<&Path>,
    footprint_doc: Option<&Path>,
    designator: Option<String>,
    package_hint: Option<String>,
    category_hint: Option<&str>,
    subcategory_hint: Option<&str>,
    mpn_hint: Option<&str>,
    description_hint: Option<&str>,
    limit: usize,
    json: bool,
) -> Result<()> {
    let total_started = Instant::now();
    let mut mark = Instant::now();
    paths.ensure()?;
    let lcsc = normalize_lcsc(raw_lcsc)?;
    let cache = CacheDb::open(paths.cache())?;
    timing("setup", mark);
    mark = Instant::now();
    let detail = cache
        .get_detail(&lcsc, ChronoDuration::hours(24), Utc::now(), true, offline)
        .ok()
        .flatten();
    if !offline && session.api.is_none() {
        session.api = Some(build_api(false)?);
    }
    let api = if offline { None } else { session.api.as_ref() };
    // Parsing the full native index is CPU-bound and independent from the
    // network lookups below; overlap it with the API work.
    let index_path = paths.index();
    let index_stamp = || -> Result<_> {
        let meta = fs::metadata(paths.index())?;
        Ok((meta.modified()?, meta.len()))
    };
    let stamp = if index_path.is_file() {
        Some(index_stamp()?)
    } else {
        None
    };
    if session.stamp != stamp {
        session.index = None;
        session.stamp = None;
    }
    let index_thread = if stamp.is_some() && session.index.is_none() {
        Some(std::thread::spawn(move || -> Result<KicadLibraryIndex> {
            Ok(KicadLibraryIndex::load(&index_path)?)
        }))
    } else {
        None
    };

    let mut resolved_symbol_uuid = symbol_uuid.clone();
    let mut resolved_footprint_uuid = footprint_uuid.clone();
    if resolved_symbol_uuid.is_none() || resolved_footprint_uuid.is_none() {
        let cached_uuid = load_doc_uuid_from_state(paths, &lcsc);
        if resolved_symbol_uuid.is_none() {
            resolved_symbol_uuid = cached_uuid.as_ref().and_then(|state| state.0.clone());
        }
        if resolved_footprint_uuid.is_none() {
            resolved_footprint_uuid = cached_uuid.as_ref().and_then(|state| state.1.clone());
        }
    }
    if let Some(api) = api {
        if (symbol_doc.is_none() && resolved_symbol_uuid.is_none())
            || (footprint_doc.is_none() && resolved_footprint_uuid.is_none())
        {
            match api.search_devices_by_codes(&[lcsc.clone()]) {
                Ok(devices) => {
                    if let Some(device) = devices.into_iter().find(|device| device.lcsc == lcsc) {
                        resolved_symbol_uuid.get_or_insert(device.symbol_uuid.unwrap_or_default());
                        resolved_footprint_uuid
                            .get_or_insert(device.footprint_uuid.unwrap_or_default());
                    }
                }
                Err(error) => eprintln!("EasyEDA 批量查询未返回可用结果（{error}）"),
            }
        }
    }
    timing("uuid-lookup", mark);
    mark = Instant::now();

    let mut symbol_target = None;
    let mut symbol_fetch_uuid = None;
    if let Some(path) = symbol_doc {
        let doc = load_document_file(path)?;
        cache.cache_document(&doc, Utc::now())?;
        symbol_target = Some(doc);
    } else if let Some(uuid) = resolved_symbol_uuid.as_deref().filter(|s| !s.is_empty()) {
        if let Some(doc) = cache.get_document(uuid)? {
            symbol_target = Some(doc);
        } else if api.is_some() {
            symbol_fetch_uuid = Some(uuid.to_owned());
        }
    }
    let mut footprint_target = None;
    let mut footprint_fetch_uuid = None;
    if let Some(path) = footprint_doc {
        let doc = load_document_file(path)?;
        cache.cache_document(&doc, Utc::now())?;
        footprint_target = Some(doc);
    } else if let Some(uuid) = resolved_footprint_uuid.as_deref().filter(|s| !s.is_empty()) {
        if let Some(doc) = cache.get_document(uuid)? {
            footprint_target = Some(doc);
        } else if api.is_some() {
            footprint_fetch_uuid = Some(uuid.to_owned());
        }
    }
    if symbol_fetch_uuid.is_some() || footprint_fetch_uuid.is_some() {
        let api = api.expect("remote UUID only queued when online");
        let (symbol_remote, footprint_remote) = std::thread::scope(
            |scope| -> Result<(Option<EasyEdaDocument>, Option<EasyEdaDocument>)> {
                let symbol_handle = symbol_fetch_uuid.as_deref().map(|uuid| {
                    scope.spawn(move || -> Result<Option<EasyEdaDocument>> {
                        match api.get_easyeda_document(uuid) {
                            Ok(doc) => Ok(Some(doc)),
                            Err(lcsc_api_client::ApiError::NotFound(_)) => Ok(None),
                            Err(error) => Err(error.into()),
                        }
                    })
                });
                let footprint_handle = footprint_fetch_uuid.as_deref().map(|uuid| {
                    scope.spawn(move || -> Result<Option<EasyEdaDocument>> {
                        match api.get_easyeda_document(uuid) {
                            Ok(doc) => Ok(Some(doc)),
                            Err(lcsc_api_client::ApiError::NotFound(_)) => Ok(None),
                            Err(error) => Err(error.into()),
                        }
                    })
                });
                let symbol = match symbol_handle {
                    Some(handle) => handle
                        .join()
                        .map_err(|_| anyhow!("符号文档下载线程异常"))??,
                    None => None,
                };
                let footprint = match footprint_handle {
                    Some(handle) => handle
                        .join()
                        .map_err(|_| anyhow!("封装文档下载线程异常"))??,
                    None => None,
                };
                Ok((symbol, footprint))
            },
        )?;
        if let Some(doc) = symbol_remote {
            cache.cache_document(&doc, Utc::now())?;
            symbol_target = Some(doc);
        }
        if let Some(doc) = footprint_remote {
            cache.cache_document(&doc, Utc::now())?;
            footprint_target = Some(doc);
        }
    }
    timing("docs", mark);
    mark = Instant::now();
    if let Some(handle) = index_thread {
        let loaded = handle
            .join()
            .map_err(|_| anyhow!("KiCad 索引加载线程异常"))??;
        if Some(index_stamp()?) != stamp {
            bail!("索引正在更新，请重试");
        }
        session.index = Some(loaded);
        session.stamp = stamp;
    }
    let index = session.index.as_ref();
    timing("index-wait", mark);
    mark = Instant::now();
    let designator_effective = designator
        .clone()
        .or_else(|| detail.as_ref().map(|d| d.detail.designator.clone()))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "U".to_owned());
    let package_effective = package_hint
        .clone()
        .or_else(|| detail.as_ref().map(|d| d.detail.package.clone()))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            footprint_target
                .as_ref()
                .map(|d| d.display_title.clone())
                .unwrap_or_default()
        });

    let mut symbol_checked = false;
    let mut footprint_checked = false;
    let mut footprint_match = if let (Some(doc), Some(index)) = (&footprint_target, index) {
        let parsed = parse_footprint_document(&doc.data_str, &doc.display_title)
            .map_err(|error| anyhow!(error))?;
        let mut result = AssetMatch::from_candidates(
            AssetKind::Footprint,
            index.match_footprints_with_designator(
                &parsed.geometry,
                Some(&package_effective),
                Some(&designator_effective),
                limit,
            ),
            format!("KiCad 原生封装候选（目标 {}）", doc.display_title),
        );
        apply_mapping(&cache, &lcsc, index, &mut result)?;
        footprint_checked = true;
        result
    } else {
        AssetMatch::missing(
            AssetKind::Footprint,
            "缺少 EasyEDA 目标封装文档或 KiCad 索引；尚未完成原生匹配",
        )
    };
    let mut symbol_match = if let (Some(doc), Some(index)) = (&symbol_target, index) {
        let parsed = parse_symbol_document(&doc.data_str, &doc.display_title)
            .map_err(|error| anyhow!(error))?;
        let catalog_part = if paths.catalog().is_file()
            && (detail.is_none()
                || category_hint.is_none()
                || subcategory_hint.is_none()
                || mpn_hint.is_none()
                || description_hint.is_none())
        {
            CatalogDb::open_read_only(paths.catalog())
                .ok()
                .and_then(|db| db.get(&lcsc).ok().flatten())
        } else {
            None
        };
        let category = category_hint
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                detail
                    .as_ref()
                    .map(|d| d.detail.first_category.trim())
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                catalog_part
                    .as_ref()
                    .map(|p| p.first_category.trim())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or("");
        let subcategory = subcategory_hint
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                detail
                    .as_ref()
                    .map(|d| d.detail.second_category.trim())
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                catalog_part
                    .as_ref()
                    .map(|p| p.second_category.trim())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or("");
        let mpn = mpn_hint
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                detail
                    .as_ref()
                    .map(|d| d.detail.mpn.trim())
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                catalog_part
                    .as_ref()
                    .map(|p| p.mpn.trim())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or("");
        let description = description_hint
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                detail
                    .as_ref()
                    .map(|d| d.detail.description.trim())
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                catalog_part
                    .as_ref()
                    .map(|p| p.description.trim())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or("");
        let ctx = SymbolContext {
            category,
            subcategory,
            mpn,
            description,
            designator: &designator_effective,
        };
        let canonical = canonical_symbol_reference(&ctx, &parsed.geometry).and_then(|c| {
            let reference = format!("{}:{}", c.library, c.name);
            let indexed = index.find_symbol(&reference)?;
            if c.pin_swapped && footprint_match.selected.is_none() {
                return None;
            }
            Some((c, reference, indexed))
        });
        let mut result = if let Some((c, canonical_ref, indexed)) = canonical {
            let canonical_candidate = MatchCandidate {
                library: c.library.to_owned(),
                asset_name: c.name,
                source_path: Some(indexed.source_path.clone()),
                score: 1.0,
                confidence: Confidence::High,
                hard_conflicts: Vec::new(),
                reasons: vec![c.reason],
                score_breakdown: Vec::new(),
                fast_path: true,
            };
            let mut candidates = vec![canonical_candidate.clone()];
            candidates.extend(
                index
                    .match_symbols(&parsed.geometry, &designator_effective, limit)
                    .into_iter()
                    .filter(|other| other.reference() != canonical_ref),
            );
            candidates.truncate(limit.max(1));
            AssetMatch {
                kind: AssetKind::Symbol,
                status: MatchStatus::KiCadMatched,
                selected: Some(canonical_candidate),
                candidates,
                requires_confirmation: false,
                note: format!("KiCad 原生符号候选（目标 {}）", doc.display_title),
            }
        } else {
            AssetMatch::from_candidates(
                AssetKind::Symbol,
                index.match_symbols(&parsed.geometry, &designator_effective, limit),
                format!("KiCad 原生符号候选（目标 {}）", doc.display_title),
            )
        };
        apply_mapping(&cache, &lcsc, index, &mut result)?;
        symbol_checked = true;
        result
    } else {
        AssetMatch::missing(
            AssetKind::Symbol,
            "缺少 EasyEDA 目标符号文档或 KiCad 索引；尚未完成原生匹配",
        )
    };
    // Explicit bindings remain usable when the upstream code lookup is unavailable.
    // Do not mark missing geometry as checked, which would authorize fallback.
    if let Some(index) = index {
        if !symbol_checked {
            apply_mapping(&cache, &lcsc, index, &mut symbol_match)?;
        }
        if !footprint_checked {
            apply_mapping(&cache, &lcsc, index, &mut footprint_match)?;
        }
    }
    timing("rank", mark);
    mark = Instant::now();
    let state = ResolutionState {
        lcsc: lcsc.clone(),
        updated_at: Utc::now().to_rfc3339(),
        resolver_version: RESOLUTION_STATE_VERSION,
        index_loaded: index.is_some(),
        package_hint: package_effective,
        symbol_doc_uuid: symbol_target
            .as_ref()
            .map(|doc| doc.uuid.clone())
            .or(resolved_symbol_uuid),
        footprint_doc_uuid: footprint_target
            .as_ref()
            .map(|doc| doc.uuid.clone())
            .or(resolved_footprint_uuid),
        symbol_checked,
        footprint_checked,
        symbol: symbol_match,
        footprint: footprint_match,
    };
    if session.worker && stamp.is_some() && Some(index_stamp()?) != stamp {
        bail!("索引已变化，请重试");
    }
    save_state(paths, &state)?;
    timing("save", mark);
    if session.worker {
        println!("{}", serde_json::to_string(&state)?);
    } else if json {
        println!("{}", serde_json::to_string_pretty(&state)?);
    } else {
        println!("原生匹配状态已保存：{}", state_path(paths, &lcsc).display());
        print_asset_match(&state.symbol);
        print_asset_match(&state.footprint);
        if state.symbol.requires_confirmation || state.footprint.requires_confirmation {
            println!("注意：存在中/弱匹配或硬约束冲突，必须手动搜索/绑定或显式 --decline-native；不会自动回滚 LCEDA。");
        }
    }
    timing("total", total_started);
    Ok(())
}

fn load_doc_uuid_from_state(
    paths: &AppPaths,
    lcsc: &str,
) -> Option<(Option<String>, Option<String>)> {
    let state = load_state(paths, lcsc).ok()?;
    Some((state.symbol_doc_uuid, state.footprint_doc_uuid))
}

fn apply_mapping(
    cache: &CacheDb,
    lcsc: &str,
    index: &KicadLibraryIndex,
    result: &mut AssetMatch,
) -> Result<()> {
    let Some(mapping) = cache.mapping(lcsc, result.kind)? else {
        return Ok(());
    };
    let reference = format!("{}:{}", mapping.library, mapping.asset_name);
    let source = match result.kind {
        AssetKind::Symbol => index.find_symbol(&reference).map(|s| &s.source_path),
        AssetKind::Footprint => index.find_footprint(&reference).map(|s| &s.source_path),
        AssetKind::Model3d => None,
    };
    if source.is_none() {
        eprintln!("已保存绑定的 {reference} 不在当前索引中，回退到自动匹配；请重新手动选择。");
        return Ok(());
    }
    let candidate = result
        .candidates
        .iter()
        .find(|candidate| {
            candidate.library == mapping.library && candidate.asset_name == mapping.asset_name
        })
        .cloned()
        .unwrap_or_else(|| MatchCandidate {
            library: mapping.library.clone(),
            asset_name: mapping.asset_name.clone(),
            source_path: source.cloned(),
            score: 1.0,
            confidence: Confidence::High,
            hard_conflicts: Vec::new(),
            reasons: vec!["来自用户手动绑定的 KiCad 原生资产".to_owned()],
            score_breakdown: Vec::new(),
            fast_path: false,
        });
    result.bind_user_candidate(candidate);
    result.note = format!("来自用户偏好绑定：{reference}");
    Ok(())
}

fn print_asset_match(result: &AssetMatch) {
    let status = match result.status {
        MatchStatus::KiCadMatched => "KiCadMatched（高置信度自动采用）",
        MatchStatus::PendingUser => "PendingUser（需人工确认/手动搜索）",
        MatchStatus::UserBound => "UserBound（用户手动绑定）",
        MatchStatus::JlcFallback => "JlcFallback（LCEDA 回滚）",
        MatchStatus::Missing => "Missing（无原生自动结果）",
    };
    println!("\n[{}] {status} — {}", result.kind.as_str(), result.note);
    if let Some(selected) = &result.selected {
        println!(
            "  已选：{}  score={:.3} conf={:?}",
            selected.reference(),
            selected.score,
            selected.confidence
        );
    }
    for (rank, candidate) in result.candidates.iter().enumerate() {
        let marker = if result
            .selected
            .as_ref()
            .is_some_and(|s| s.reference() == candidate.reference())
        {
            "*"
        } else {
            " "
        };
        let conflicts = if candidate.hard_conflicts.is_empty() {
            String::new()
        } else {
            format!(" 冲突：{}", candidate.hard_conflicts.join("；"))
        };
        println!(
            "  {marker}{}. {}  score={:.3} {} conf={:?}{conflicts}",
            rank + 1,
            candidate.reference(),
            candidate.score,
            if candidate.eligible_for_auto() && candidate.fast_path {
                "[auto:fast]"
            } else if candidate.eligible_for_auto() {
                "[auto]"
            } else {
                "[review]"
            },
            candidate.confidence
        );
        for component in &candidate.score_breakdown {
            if component.contribution > 0.0 || component.value > 0.0 {
                println!(
                    "       {} +{:.3}（{}）",
                    component.name, component.contribution, component.detail
                );
            }
        }
    }
}

fn cmd_manual_search(paths: &AppPaths, kind: AssetKind, query: &str, limit: usize) -> Result<()> {
    let index = load_index(paths)?;
    match kind {
        AssetKind::Symbol => {
            let results = index.search_symbols(query, limit);
            println!("KiCad 原生符号搜索结果：{} 条", results.len());
            for entry in results {
                println!(
                    "  {}:{}  pins={}  ref={}  {}",
                    entry.library,
                    entry.name,
                    entry.pins.len(),
                    entry.designator,
                    entry.source_path
                );
            }
        }
        _ => {
            let results = index.search_footprints(query, limit);
            println!("KiCad 原生封装搜索结果：{} 条", results.len());
            for entry in results {
                println!(
                    "  {}:{}  pads={}  {}",
                    entry.library,
                    entry.name,
                    entry.pads.len(),
                    entry.source_path
                );
            }
        }
    }
    println!("确认后用 bind 命令绑定；不会自动下载或覆盖为 LCEDA 资产。");
    Ok(())
}

fn cmd_bind(paths: &AppPaths, raw_lcsc: &str, kind: AssetKind, reference: &str) -> Result<()> {
    paths.ensure()?;
    let lcsc = normalize_lcsc(raw_lcsc)?;
    let (library, asset_name) = reference
        .split_once(':')
        .ok_or_else(|| anyhow!("引用应形如 库名:资产名"))?;
    let index = load_index(paths)?;
    let source_path = match kind {
        AssetKind::Symbol => index
            .find_symbol(reference)
            .map(|entry| entry.source_path.clone()),
        _ => index
            .find_footprint(reference)
            .map(|entry| entry.source_path.clone()),
    }
    .ok_or_else(|| anyhow!("索引中没有 KiCad 原生资产 {reference}；请先用 manual-search 查找"))?;
    let cache = CacheDb::open(paths.cache())?;
    cache.save_mapping(&lcsc, kind, library, asset_name, Utc::now())?;
    if let Ok(mut state) = load_state(paths, &lcsc) {
        let candidate = MatchCandidate {
            library: library.to_owned(),
            asset_name: asset_name.to_owned(),
            source_path: Some(source_path),
            score: 1.0,
            confidence: Confidence::High,
            hard_conflicts: Vec::new(),
            reasons: vec!["用户手动搜索/选择后绑定".to_owned()],
            score_breakdown: Vec::new(),
            fast_path: false,
        };
        let block = state.asset_mut(kind);
        block.bind_user_candidate(candidate);
        block.note = format!("来自用户手动绑定：{reference}");
        state.updated_at = Utc::now().to_rfc3339();
        save_state(paths, &state)?;
    }
    println!("已绑定 {lcsc} {} -> {reference}", kind.as_str());
    Ok(())
}

fn cmd_unbind(paths: &AppPaths, raw_lcsc: &str, kind: AssetKind) -> Result<()> {
    paths.ensure()?;
    let lcsc = normalize_lcsc(raw_lcsc)?;
    let cache = CacheDb::open(paths.cache())?;
    let removed = cache.delete_mapping(&lcsc, kind)?;
    if let Ok(mut state) = load_state(paths, &lcsc) {
        let block = state.asset_mut(kind);
        if block.status == MatchStatus::UserBound {
            block.selected = None;
            block.status = if block.candidates.is_empty() {
                MatchStatus::Missing
            } else {
                MatchStatus::PendingUser
            };
            block.requires_confirmation = !block.candidates.is_empty();
            block.note = "已移除手动绑定；请重新确认".to_owned();
        }
        state.updated_at = Utc::now().to_rfc3339();
        save_state(paths, &state)?;
    }
    println!(
        "{} {lcsc} {} 绑定",
        if removed { "已删除" } else { "不存在" },
        kind.as_str()
    );
    Ok(())
}

fn cmd_mappings(paths: &AppPaths) -> Result<()> {
    let cache = CacheDb::open(paths.cache())?;
    let mappings = cache.mappings()?;
    if mappings.is_empty() {
        println!("没有保存的手动绑定。");
    }
    for mapping in mappings {
        println!(
            "{} {} -> {}:{} ({})",
            mapping.lcsc,
            mapping.asset_kind.as_str(),
            mapping.library,
            mapping.asset_name,
            mapping.created_at.to_rfc3339()
        );
    }
    Ok(())
}

fn cmd_fallback(
    paths: &AppPaths,
    offline: bool,
    raw_lcsc: &str,
    kind: AssetKind,
    doc_file: Option<&Path>,
    project_dir: Option<&Path>,
    decline_native: bool,
    with_3d: bool,
) -> Result<()> {
    let total_started = Instant::now();
    let mut mark = Instant::now();
    paths.ensure()?;
    let lcsc = normalize_lcsc(raw_lcsc)?;
    let mut state = load_state(paths, &lcsc)
        .with_context(|| "缺少原生匹配状态，请先运行 match；不会直接回滚 LCEDA")?;
    let checked = state.checked(kind);
    let block = state.asset_mut(kind);
    if decline_native && !matches!(block.status, MatchStatus::JlcFallback) {
        block.approve_fallback("用户显式拒绝/跳过 KiCad 原生候选，批准 LCEDA 回滚");
    }
    let allow = match block.status {
        MatchStatus::JlcFallback => true,
        MatchStatus::Missing
            if checked && block.candidates.is_empty() && !block.requires_confirmation =>
        {
            true
        }
        MatchStatus::KiCadMatched | MatchStatus::UserBound | MatchStatus::PendingUser => false,
        MatchStatus::Missing => false,
    };
    if !allow {
        let message = match block.status {
            MatchStatus::KiCadMatched | MatchStatus::UserBound => {
                "已有 KiCad 原生绑定。若坚持回滚，请显式添加 --decline-native"
            }
            MatchStatus::PendingUser => {
                "存在中/弱匹配或冲突候选，请先 manual-search/bind 或确认后显式添加 --decline-native"
            }
            _ => {
                "尚未完成 KiCad 原生匹配（缺目标文档或索引），不能直接回滚；请先准备目标文档与索引"
            }
        };
        bail!("{message}");
    }
    let cache = CacheDb::open(paths.cache())?;
    timing("setup", mark);
    mark = Instant::now();
    let doc = if let Some(path) = doc_file {
        load_document_file(path)?
    } else if let Some(uuid) = state.doc_uuid(kind) {
        if let Some(cached) = cache.get_document(&uuid)? {
            cached
        } else if let Some(api) = if offline {
            None
        } else {
            Some(build_api(false)?)
        }
        .as_ref()
        {
            let doc = api.get_easyeda_document(&uuid)?;
            cache.cache_document(&doc, Utc::now())?;
            doc
        } else {
            bail!("离线缓存缺少文档 {uuid}，请提供 --doc-file")
        }
    } else {
        bail!("没有目标文档：请用 --doc-file 提供 EasyEDA 文档")
    };
    timing("doc", mark);
    mark = Instant::now();
    let detail = cache
        .get_detail(&lcsc, ChronoDuration::hours(24), Utc::now(), true, offline)
        .ok()
        .flatten();
    let fields = if let Some(detail) = detail {
        make_asset_fields(&lcsc, &state, Some(&detail.detail))?
    } else {
        let part = CatalogDb::open_read_only(paths.catalog())?
            .get(&lcsc)?
            .ok_or_else(|| anyhow!("缺少 {lcsc} 的详情或本地目录字段"))?;
        let prefix = match part.first_category.as_str() {
            "Capacitors" => "C",
            "Resistors" => "R",
            "Inductors" => "L",
            "Diodes" => "D",
            "Transistors" => "Q",
            _ => "U",
        };
        AssetFields {
            lcsc: lcsc.clone(),
            value: part.mpn.clone(),
            mpn: part.mpn,
            footprint: state
                .footprint
                .selected
                .as_ref()
                .map(|c| c.reference())
                .unwrap_or_else(|| format!("lcsc-picker:LCSC_{lcsc}")),
            datasheet: part.datasheet,
            description: part.description,
            manufacturer: part.manufacturer,
            reference_prefix: prefix.into(),
            datasheet_note: String::new(),
        }
    };
    timing("fields", mark);
    mark = Instant::now();
    let project_root = project_dir.unwrap_or(&paths.root).join("lcsc-picker");
    let assets = ProjectAssets::new(&project_root);
    let outcome_note = match kind {
        AssetKind::Symbol => {
            let converted =
                build_symbol(&doc, &fields, Utc::now()).map_err(|error| anyhow!(error))?;
            let outcome = assets
                .install_symbol(&converted)
                .map_err(|error| anyhow!(error))?;
            format!(
                "符号 {}（{}）→ {}",
                converted.name,
                format!("{outcome:?}"),
                assets.symbol_library_path().display()
            )
        }
        AssetKind::Footprint => {
            let mut converted =
                build_footprint(&doc, &fields, Utc::now()).map_err(|error| anyhow!(error))?;
            // Automatically link an already-archived project 3D model, or fetch on
            // demand when `--with-3d` is requested (strictly non-blocking).
            let existing_model_uri = ["step", "stp", "wrl"].iter().find_map(|ext| {
                let p = assets.model_path(&fields.lcsc, ext).ok()?;
                p.is_file().then(|| {
                    format!(
                        "${{KIPRJMOD}}/lcsc-picker/3dmodels/LCSC_{}.{ext}",
                        fields.lcsc
                    )
                })
            });
            let model_uri = existing_model_uri.or_else(|| {
                if with_3d {
                    try_fetch_and_install_model_3d(
                        &assets,
                        &fields.lcsc,
                        doc.model_3d_uri.as_deref(),
                        offline,
                    )
                } else {
                    None
                }
            });
            if let Some(uri) = model_uri.as_deref() {
                if let Ok(parsed) = parse_footprint_document(&doc.data_str, &doc.display_title) {
                    if let Ok(src) =
                        emit_footprint_with_model(&converted.name, &parsed, &fields, Some(uri))
                    {
                        converted.kicad_source = src;
                    }
                }
            }
            let outcome = assets
                .install_footprint(&converted)
                .map_err(|error| anyhow!(error))?;
            let model_note = if let Some(uri) = model_uri {
                format!("（已关联 3D 模型 {uri}）")
            } else {
                String::new()
            };
            format!(
                "封装 {}（{}）→ {}{model_note}",
                converted.name,
                format!("{outcome:?}"),
                assets.footprint_path(&converted.name).display()
            )
        }
        AssetKind::Model3d => {
            let Some(kicad_uri) = try_fetch_and_install_model_3d(
                &assets,
                &fields.lcsc,
                doc.model_3d_uri.as_deref(),
                offline,
            ) else {
                return Ok(());
            };
            format!("3D 模型 {} → {kicad_uri}", fields.lcsc)
        }
    };
    timing("convert-install", mark);
    mark = Instant::now();
    let block = state.asset_mut(kind);
    block.mark_jlc_fallback(format!(
        "LCEDA 回滚成功：{}（源 UUID {}）",
        doc.display_title, doc.uuid
    ));
    state.updated_at = Utc::now().to_rfc3339();
    save_state(paths, &state)?;
    timing("save", mark);
    println!("LCEDA 回滚：{outcome_note}");
    println!(
        "来源：{} {}，抓取时间 {}",
        doc.uuid,
        doc.updated_at.as_deref().unwrap_or("-"),
        Utc::now().to_rfc3339()
    );
    timing("total", total_started);
    Ok(())
}

fn try_fetch_and_install_model_3d(
    assets: &ProjectAssets,
    lcsc: &str,
    model_url: Option<&str>,
    offline: bool,
) -> Option<String> {
    let Some(uri) = model_url.filter(|s| !s.trim().is_empty()) else {
        eprintln!("3D 模型缺失（不阻塞符号/封装放置）：{lcsc}");
        return None;
    };
    if offline {
        eprintln!("离线模式跳过 3D 模型下载（不阻塞符号/封装放置）：{uri}");
        return None;
    }
    let ext = uri
        .rsplit('.')
        .next()
        .map(|s| s.split('?').next().unwrap_or(s).to_ascii_lowercase())
        .filter(|e| matches!(e.as_str(), "step" | "stp" | "wrl"))
        .unwrap_or_else(|| "step".to_owned());
    let transport = match ReqwestTransport::new(std::time::Duration::from_secs(30), 20 * 1024 * 1024) {
        Ok(t) => t,
        Err(error) => {
            eprintln!("3D 下载客户端初始化失败（不阻塞）：{error}");
            return None;
        }
    };
    let request = lcsc_api_client::HttpRequest::get(uri);
    match lcsc_api_client::HttpTransport::send(&transport, &request) {
        Ok(resp) if (200..300).contains(&resp.status) => {
            match assets.install_model_3d(lcsc, &ext, &resp.body) {
                Ok((_disk_path, kicad_uri, _outcome)) => Some(kicad_uri),
                Err(error) => {
                    eprintln!("3D 模型校验未通过（不阻塞符号/封装放置）：{error}");
                    None
                }
            }
        }
        Ok(resp) => {
            eprintln!("3D 模型下载返回 HTTP {}（不阻塞符号/封装放置）", resp.status);
            None
        }
        Err(error) => {
            eprintln!("3D 模型下载失败（不阻塞符号/封装放置）：{error}");
            None
        }
    }
}

fn make_asset_fields(
    lcsc: &str,
    state: &ResolutionState,
    detail: Option<&ComponentDetail>,
) -> Result<AssetFields> {
    let Some(detail) = detail else {
        bail!("缺少 {lcsc} 的详情缓存；请先在线运行 detail 或提供缓存，以生成准确字段");
    };
    let value = match detail.attribute("Resistance") {
        Some(resistance) => match detail.attribute("Tolerance") {
            Some(tolerance) => format!("{resistance} {tolerance}"),
            None => resistance.to_owned(),
        },
        None => {
            if detail.mpn.is_empty() {
                detail.name.clone()
            } else {
                detail.mpn.clone()
            }
        }
    };
    let footprint_ref = state
        .footprint
        .selected
        .as_ref()
        .filter(|_candidate| state.footprint.status != MatchStatus::JlcFallback)
        .map(|candidate| candidate.reference())
        .unwrap_or_else(|| format!("lcsc-picker:LCSC_{lcsc}"));
    // A pending/low-confidence footprint must not be silently referenced.
    let footprint_ref = if state.footprint.status == MatchStatus::PendingUser {
        format!("lcsc-picker:LCSC_{lcsc}")
    } else {
        footprint_ref
    };
    Ok(AssetFields {
        lcsc: lcsc.to_owned(),
        value,
        footprint: footprint_ref,
        datasheet: detail.datasheet_url.clone().unwrap_or_default(),
        description: detail.description.clone(),
        mpn: detail.mpn.clone(),
        manufacturer: detail.brand.clone(),
        reference_prefix: detail.designator.clone(),
        datasheet_note: String::new(),
    })
}

fn load_index(paths: &AppPaths) -> Result<KicadLibraryIndex> {
    if !paths.index().is_file() {
        bail!(
            "尚未建立 KiCad 索引：{}；请先运行 index-kicad",
            paths.index().display()
        );
    }
    Ok(KicadLibraryIndex::load(&paths.index())?)
}

fn load_document_file(path: &Path) -> Result<EasyEdaDocument> {
    let bytes =
        fs::read(path).with_context(|| format!("读取 EasyEDA 文档失败：{}", path.display()))?;
    if let Ok(doc) = serde_json::from_slice::<EasyEdaDocument>(&bytes) {
        return Ok(doc);
    }
    parse_easyeda_document_json(&bytes).map_err(|error| anyhow!(error))
}

fn state_path(paths: &AppPaths, lcsc: &str) -> PathBuf {
    paths.resolutions().join(format!("{lcsc}.json"))
}

fn load_state(paths: &AppPaths, lcsc: &str) -> Result<ResolutionState> {
    let bytes = fs::read(state_path(paths, lcsc))?;
    Ok(serde_json::from_slice(&bytes)?)
}

fn save_state(paths: &AppPaths, state: &ResolutionState) -> Result<()> {
    fs::create_dir_all(paths.resolutions())?;
    let path = state_path(paths, &state.lcsc);
    // Different toolbar hosts can resolve the same part concurrently.
    let temporary = path.with_extension(format!("json.{}.tmp", std::process::id()));
    fs::write(&temporary, serde_json::to_vec_pretty(state)?)?;
    if let Err(error) = fs::rename(&temporary, path) {
        let _ = fs::remove_file(&temporary);
        return Err(error.into());
    }
    Ok(())
}

fn library_name(library_type: LibraryType) -> &'static str {
    match library_type {
        LibraryType::Basic => "Basic",
        LibraryType::Preferred => "Preferred",
        LibraryType::Extended => "Extended",
        LibraryType::Unknown => "未知",
    }
}

fn truncate(text: &str, max_chars: usize) -> String {
    let mut out: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        out.push('…');
    }
    out
}
