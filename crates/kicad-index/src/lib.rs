//! Read-only, incrementally cached index of KiCad native symbol, footprint,
//! and 3D-model libraries.  This crate never writes into a KiCad installation.

pub mod sexpr;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use chrono::Utc;
use lcsc_domain::{
    common_symbol_names, normalize_designator_prefix, score_footprint_with_designator,
    score_symbol, FootprintGeometry, MatchCandidate, PadGeometry, PadLayer, PadShape,
    SymbolGeometry, SymbolPin,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::sexpr::{parse as parse_sexpr, SExpr};

pub const INDEX_FORMAT_VERSION: u32 = 1;

#[derive(Debug, Error)]
pub enum IndexError {
    #[error("KiCad 库路径不存在或无可用子目录：{0}")]
    MissingRoot(String),
    #[error("库文件读取失败（{path}）：{source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("索引缓存读写失败：{0}")]
    Cache(String),
    #[error("S-expression 解析失败（{path}）：{message}")]
    Parse { path: String, message: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IndexedSymbol {
    pub library: String,
    pub name: String,
    pub designator: String,
    pub pins: Vec<SymbolPin>,
    pub source_path: String,
}

impl IndexedSymbol {
    pub fn geometry(&self) -> SymbolGeometry {
        SymbolGeometry {
            name: self.name.clone(),
            designator: self.designator.clone(),
            pins: self.pins.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IndexedFootprint {
    pub library: String,
    pub name: String,
    pub pads: Vec<PadGeometry>,
    pub model_refs: Vec<String>,
    pub source_path: String,
}

impl IndexedFootprint {
    pub fn geometry(&self) -> FootprintGeometry {
        FootprintGeometry {
            name: self.name.clone(),
            pads: self.pads.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexedModel {
    pub library: String,
    pub name: String,
    pub extension: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SourceFile {
    path: String,
    kind: String,
    size: u64,
    modified_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KicadLibraryIndex {
    pub format_version: u32,
    pub kicad_root: String,
    pub generated_at: String,
    pub symbols: Vec<IndexedSymbol>,
    pub footprints: Vec<IndexedFootprint>,
    pub models: Vec<IndexedModel>,
    files: Vec<SourceFile>,
}

#[derive(Debug, Clone, Default)]
pub struct IndexOptions {
    pub symbol_libraries: Option<Vec<String>>,
    pub footprint_libraries: Option<Vec<String>>,
    pub include_models: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IndexStats {
    pub symbols: usize,
    pub footprints: usize,
    pub models: usize,
    pub parsed_files: usize,
    pub reused_files: usize,
    pub skipped_files: usize,
}

const BINARY_MAGIC: &[u8; 4] = b"LKI1";

fn binary_sidecar_path(path: &Path) -> PathBuf {
    path.with_extension("bin")
}

fn file_stamp(path: &Path) -> Option<(u64, u64)> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_nanos() as u64;
    Some((meta.len(), mtime))
}

struct BinWriter(Vec<u8>);

impl BinWriter {
    fn new() -> Self {
        Self(Vec::with_capacity(1024 * 64))
    }
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn f64(&mut self, v: f64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn opt_f64(&mut self, v: Option<f64>) {
        match v {
            Some(x) => {
                self.u8(1);
                self.f64(x);
            }
            None => self.u8(0),
        }
    }
    fn str(&mut self, s: &str) {
        self.u32(s.len() as u32);
        self.0.extend_from_slice(s.as_bytes());
    }
}

struct BinReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> BinReader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n)?;
        let slice = self.buf.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    fn f64(&mut self) -> Option<f64> {
        Some(f64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    fn opt_f64(&mut self) -> Option<Option<f64>> {
        match self.u8()? {
            0 => Some(None),
            1 => Some(Some(self.f64()?)),
            _ => None,
        }
    }
    fn str(&mut self) -> Option<String> {
        let len = self.u32()? as usize;
        let bytes = self.take(len)?;
        std::str::from_utf8(bytes).ok().map(str::to_owned)
    }
}

fn encode_binary(index: &KicadLibraryIndex, source_len: u64, source_mtime: u64) -> Vec<u8> {
    let mut w = BinWriter::new();
    w.0.extend_from_slice(BINARY_MAGIC);
    w.u32(index.format_version);
    w.u64(source_len);
    w.u64(source_mtime);
    w.str(&index.kicad_root);
    w.str(&index.generated_at);
    w.u32(index.symbols.len() as u32);
    for sym in &index.symbols {
        w.str(&sym.library);
        w.str(&sym.name);
        w.str(&sym.designator);
        w.str(&sym.source_path);
        w.u32(sym.pins.len() as u32);
        for p in &sym.pins {
            w.str(&p.number);
            w.str(&p.name);
            w.str(&p.electrical_type);
            w.f64(p.x_mm);
            w.f64(p.y_mm);
            w.f64(p.rotation_deg);
            w.f64(p.length_mm);
        }
    }
    w.u32(index.footprints.len() as u32);
    for fp in &index.footprints {
        w.str(&fp.library);
        w.str(&fp.name);
        w.str(&fp.source_path);
        w.u32(fp.model_refs.len() as u32);
        for m in &fp.model_refs {
            w.str(m);
        }
        w.u32(fp.pads.len() as u32);
        for p in &fp.pads {
            w.str(&p.number);
            w.f64(p.x_mm);
            w.f64(p.y_mm);
            w.f64(p.rotation_deg);
            w.f64(p.width_mm);
            w.f64(p.height_mm);
            w.u8(match p.shape {
                PadShape::Rect => 0,
                PadShape::Round => 1,
                PadShape::Ellipse => 2,
                PadShape::Poly => 3,
                PadShape::Obb => 4,
            });
            match p.layer {
                PadLayer::Top => w.u8(0),
                PadLayer::Bottom => w.u8(1),
                PadLayer::Multi => w.u8(2),
                PadLayer::Other(code) => {
                    w.u8(3);
                    w.u32(code as u32);
                }
            }
            w.opt_f64(p.hole_diameter_mm);
        }
    }
    w.u32(index.models.len() as u32);
    for m in &index.models {
        w.str(&m.library);
        w.str(&m.name);
        w.str(&m.extension);
        w.str(&m.path);
    }
    w.u32(index.files.len() as u32);
    for f in &index.files {
        w.str(&f.path);
        w.str(&f.kind);
        w.u64(f.size);
        w.u64(f.modified_secs);
    }
    w.0
}

fn decode_binary(bytes: &[u8], expected_stamp: Option<(u64, u64)>) -> Option<KicadLibraryIndex> {
    let mut r = BinReader::new(bytes);
    if r.take(4)? != BINARY_MAGIC {
        return None;
    }
    let format_version = r.u32()?;
    if format_version != INDEX_FORMAT_VERSION {
        return None;
    }
    let src_len = r.u64()?;
    let src_mtime = r.u64()?;
    if let Some((len, mtime)) = expected_stamp {
        if src_len != len || src_mtime != mtime {
            return None;
        }
    }
    let kicad_root = r.str()?;
    let generated_at = r.str()?;
    let sym_count = r.u32()? as usize;
    let mut symbols = Vec::with_capacity(sym_count);
    for _ in 0..sym_count {
        let library = r.str()?;
        let name = r.str()?;
        let designator = r.str()?;
        let source_path = r.str()?;
        let pin_count = r.u32()? as usize;
        let mut pins = Vec::with_capacity(pin_count);
        for _ in 0..pin_count {
            pins.push(SymbolPin {
                number: r.str()?,
                name: r.str()?,
                electrical_type: r.str()?,
                x_mm: r.f64()?,
                y_mm: r.f64()?,
                rotation_deg: r.f64()?,
                length_mm: r.f64()?,
                unit: None,
            });
        }
        symbols.push(IndexedSymbol {
            library,
            name,
            designator,
            pins,
            source_path,
        });
    }
    let fp_count = r.u32()? as usize;
    let mut footprints = Vec::with_capacity(fp_count);
    for _ in 0..fp_count {
        let library = r.str()?;
        let name = r.str()?;
        let source_path = r.str()?;
        let mr_count = r.u32()? as usize;
        let mut model_refs = Vec::with_capacity(mr_count);
        for _ in 0..mr_count {
            model_refs.push(r.str()?);
        }
        let pad_count = r.u32()? as usize;
        let mut pads = Vec::with_capacity(pad_count);
        for _ in 0..pad_count {
            let number = r.str()?;
            let x_mm = r.f64()?;
            let y_mm = r.f64()?;
            let rotation_deg = r.f64()?;
            let width_mm = r.f64()?;
            let height_mm = r.f64()?;
            let shape = match r.u8()? {
                0 => PadShape::Rect,
                1 => PadShape::Round,
                2 => PadShape::Ellipse,
                3 => PadShape::Poly,
                4 => PadShape::Obb,
                _ => return None,
            };
            let layer = match r.u8()? {
                0 => PadLayer::Top,
                1 => PadLayer::Bottom,
                2 => PadLayer::Multi,
                3 => PadLayer::Other(r.u32()? as i32),
                _ => return None,
            };
            let hole_diameter_mm = r.opt_f64()?;
            pads.push(PadGeometry {
                number,
                x_mm,
                y_mm,
                rotation_deg,
                width_mm,
                height_mm,
                shape,
                layer,
                hole_diameter_mm,
                hole_slot_mm: None,
            });
        }
        footprints.push(IndexedFootprint {
            library,
            name,
            pads,
            model_refs,
            source_path,
        });
    }
    let m_count = r.u32()? as usize;
    let mut models = Vec::with_capacity(m_count);
    for _ in 0..m_count {
        models.push(IndexedModel {
            library: r.str()?,
            name: r.str()?,
            extension: r.str()?,
            path: r.str()?,
        });
    }
    let f_count = r.u32()? as usize;
    let mut files = Vec::with_capacity(f_count);
    for _ in 0..f_count {
        files.push(SourceFile {
            path: r.str()?,
            kind: r.str()?,
            size: r.u64()?,
            modified_secs: r.u64()?,
        });
    }
    Some(KicadLibraryIndex {
        format_version,
        kicad_root,
        generated_at,
        symbols,
        footprints,
        models,
        files,
    })
}

fn write_binary_sidecar(index: &KicadLibraryIndex, json_path: &Path) {
    let Some((src_len, src_mtime)) = file_stamp(json_path) else {
        return;
    };
    let bin_path = binary_sidecar_path(json_path);
    let tmp = append_suffix(&bin_path, ".tmp");
    let bytes = encode_binary(index, src_len, src_mtime);
    if fs::write(&tmp, bytes).is_ok() {
        let _ = fs::remove_file(&bin_path);
        let _ = fs::rename(&tmp, &bin_path);
    }
}

impl KicadLibraryIndex {
    pub fn load(path: &Path) -> Result<Self, IndexError> {
        let bin_path = binary_sidecar_path(path);
        if path.extension().is_some_and(|e| e == "bin") {
            let bytes = fs::read(path).map_err(|source| IndexError::Io {
                path: path.display().to_string(),
                source,
            })?;
            return decode_binary(&bytes, None)
                .ok_or_else(|| IndexError::Cache("二进制索引缓存无效".to_owned()));
        }
        if let Some(stamp) = file_stamp(path) {
            if let Ok(bytes) = fs::read(&bin_path) {
                if let Some(index) = decode_binary(&bytes, Some(stamp)) {
                    return Ok(index);
                }
            }
        }
        let bytes = fs::read(path).map_err(|source| IndexError::Io {
            path: path.display().to_string(),
            source,
        })?;
        let index: Self = serde_json::from_slice(&bytes)
            .map_err(|error| IndexError::Cache(format!("索引缓存 JSON 无效：{error}")))?;
        if index.format_version != INDEX_FORMAT_VERSION {
            return Err(IndexError::Cache(format!(
                "索引缓存版本 {} 不受支持",
                index.format_version
            )));
        }
        write_binary_sidecar(&index, path);
        Ok(index)
    }

    pub fn save(&self, path: &Path) -> Result<(), IndexError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| IndexError::Io {
                path: parent.display().to_string(),
                source,
            })?;
        }
        let temporary = append_suffix(path, ".tmp");
        let bytes = serde_json::to_vec(self)
            .map_err(|error| IndexError::Cache(format!("无法序列化索引：{error}")))?;
        fs::write(&temporary, bytes).map_err(|source| IndexError::Io {
            path: temporary.display().to_string(),
            source,
        })?;
        if path.exists() {
            fs::remove_file(path).map_err(|source| IndexError::Io {
                path: path.display().to_string(),
                source,
            })?;
        }
        fs::rename(&temporary, path).map_err(|source| IndexError::Io {
            path: path.display().to_string(),
            source,
        })?;
        write_binary_sidecar(self, path);
        Ok(())
    }

    pub fn find_symbol(&self, reference: &str) -> Option<&IndexedSymbol> {
        let (library, name) = reference.split_once(':')?;
        self.symbols
            .iter()
            .find(|entry| entry.library == library && entry.name == name)
    }

    pub fn find_footprint(&self, reference: &str) -> Option<&IndexedFootprint> {
        let (library, name) = reference.split_once(':')?;
        self.footprints
            .iter()
            .find(|entry| entry.library == library && entry.name == name)
    }

    /// Rank native symbol candidates.  A high-confidence, conflict-free
    /// candidate may be auto-applied; every other non-empty result must go to
    /// the manual review/search stage rather than being replaced by LCEDA.
    pub fn match_symbols(
        &self,
        target: &SymbolGeometry,
        designator: &str,
        limit: usize,
    ) -> Vec<MatchCandidate> {
        let hints = common_symbol_names(designator, target.pins.len());
        let mut candidates = Vec::new();
        for symbol in &self.symbols {
            if symbol.pins.len() != target.pins.len() {
                continue;
            }
            let geometry = symbol.geometry();
            let mut candidate =
                score_symbol(&symbol.library, &symbol.name, &geometry, target, designator);
            if hints.iter().any(|hint| *hint == symbol.name) {
                candidate.reasons.push(format!(
                    "常用符号提示：{} 脚位号 {designator}",
                    target.pins.len()
                ));
            }
            candidate.source_path = Some(symbol.source_path.clone());
            candidates.push(candidate);
        }
        candidates.sort_by(|a, b| {
            b.eligible_for_auto()
                .cmp(&a.eligible_for_auto())
                .then_with(|| {
                    b.score
                        .partial_cmp(&a.score)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| a.asset_name.len().cmp(&b.asset_name.len()))
                .then_with(|| a.reference().cmp(&b.reference()))
        });
        candidates.truncate(limit.max(1));
        candidates
    }

    /// Rank native footprint candidates using name hints plus hard geometry
    /// checks.  Same-named candidates with wrong geometry never auto-apply.
    pub fn match_footprints(
        &self,
        target: &FootprintGeometry,
        package_hint: Option<&str>,
        limit: usize,
    ) -> Vec<MatchCandidate> {
        self.match_footprints_with_designator(target, package_hint, None, limit)
    }

    /// Rank native footprint candidates with an optional component designator
    /// category guard (R/C/L) for package-identity fast-lane decisions.
    pub fn match_footprints_with_designator(
        &self,
        target: &FootprintGeometry,
        package_hint: Option<&str>,
        designator: Option<&str>,
        limit: usize,
    ) -> Vec<MatchCandidate> {
        let mut candidates = Vec::new();
        for footprint in &self.footprints {
            if footprint.pads.len() != target.pads.len() {
                continue;
            }
            let geometry = footprint.geometry();
            let mut candidate = score_footprint_with_designator(
                &footprint.library,
                &footprint.name,
                &geometry,
                target,
                package_hint,
                designator,
            );
            candidate.source_path = Some(footprint.source_path.clone());
            candidates.push(candidate);
        }
        candidates.sort_by(|a, b| {
            b.eligible_for_auto()
                .cmp(&a.eligible_for_auto())
                .then_with(|| b.fast_path.cmp(&a.fast_path))
                .then_with(|| {
                    b.score
                        .partial_cmp(&a.score)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| a.reference().cmp(&b.reference()))
        });
        candidates.truncate(limit.max(1));
        candidates
    }

    pub fn search_symbols(&self, query: &str, limit: usize) -> Vec<&IndexedSymbol> {
        let needle = query.trim().to_ascii_lowercase();
        self.symbols
            .iter()
            .filter(|entry| {
                needle.is_empty()
                    || entry.name.to_ascii_lowercase().contains(&needle)
                    || entry.library.to_ascii_lowercase().contains(&needle)
            })
            .take(limit)
            .collect()
    }

    pub fn search_footprints(&self, query: &str, limit: usize) -> Vec<&IndexedFootprint> {
        let needle = query.trim().to_ascii_lowercase();
        self.footprints
            .iter()
            .filter(|entry| {
                needle.is_empty()
                    || entry.name.to_ascii_lowercase().contains(&needle)
                    || entry.library.to_ascii_lowercase().contains(&needle)
            })
            .take(limit)
            .collect()
    }

    pub fn find_model(&self, footprint_name: &str) -> Option<&IndexedModel> {
        let normalized = footprint_name.trim().to_ascii_lowercase();
        self.models
            .iter()
            .find(|model| model.name.to_ascii_lowercase() == normalized)
            .or_else(|| {
                self.models.iter().find(|model| {
                    !normalized.is_empty() && model.name.to_ascii_lowercase().contains(&normalized)
                })
            })
    }
}

/// Build (or incrementally refresh) an index from a KiCad installation root.
pub fn build_index(
    kicad_root: &Path,
    options: &IndexOptions,
    previous: Option<&KicadLibraryIndex>,
) -> Result<(KicadLibraryIndex, IndexStats), IndexError> {
    let share = resolve_share_root(kicad_root)?;
    let symbols_dir = share.join("symbols");
    let footprints_dir = share.join("footprints");
    let models_dir = share.join("3dmodels");
    let previous_files: HashMap<&str, &SourceFile> = previous
        .map(|index| {
            index
                .files
                .iter()
                .map(|file| (file.path.as_str(), file))
                .collect()
        })
        .unwrap_or_default();
    let mut stats = IndexStats::default();
    let mut files = Vec::new();
    let mut symbols = Vec::new();
    let mut footprints = Vec::new();
    let mut models = Vec::new();
    let previous_index = previous;

    if symbols_dir.is_dir() {
        for path in sorted_files(&symbols_dir, "kicad_sym")? {
            let library = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_owned();
            if !selected(&options.symbol_libraries, &library) {
                continue;
            }
            let Some(meta) = source_file(&path, "symbol")? else {
                continue;
            };
            if previous_files
                .get(meta.path.as_str())
                .is_some_and(|old| *old == &meta)
            {
                if let Some(previous) = previous_index {
                    symbols.extend(
                        previous
                            .symbols
                            .iter()
                            .filter(|s| s.source_path == meta.path)
                            .cloned(),
                    );
                    stats.reused_files += 1;
                    files.push(meta);
                    continue;
                }
            }
            let text = fs::read_to_string(&path).map_err(|source| IndexError::Io {
                path: path.display().to_string(),
                source,
            })?;
            let parsed = parse_symbol_library(&text, &library, &meta.path).map_err(|message| {
                IndexError::Parse {
                    path: meta.path.clone(),
                    message,
                }
            })?;
            if parsed.is_empty() {
                stats.skipped_files += 1;
            }
            symbols.extend(parsed);
            stats.parsed_files += 1;
            files.push(meta);
        }
    }
    if footprints_dir.is_dir() {
        for directory in sorted_dirs(&footprints_dir)? {
            let Some(library) = directory
                .file_name()
                .and_then(|s| s.to_str())
                .map(|s| s.strip_suffix(".pretty").unwrap_or(s))
                .map(ToOwned::to_owned)
            else {
                continue;
            };
            if !selected(&options.footprint_libraries, &library) {
                continue;
            }
            for path in sorted_files(&directory, "kicad_mod")? {
                let Some(meta) = source_file(&path, "footprint")? else {
                    continue;
                };
                if previous_files
                    .get(meta.path.as_str())
                    .is_some_and(|old| *old == &meta)
                {
                    if let Some(previous) = previous_index {
                        footprints.extend(
                            previous
                                .footprints
                                .iter()
                                .filter(|f| f.source_path == meta.path)
                                .cloned(),
                        );
                        stats.reused_files += 1;
                        files.push(meta);
                        continue;
                    }
                }
                let text = fs::read_to_string(&path).map_err(|source| IndexError::Io {
                    path: path.display().to_string(),
                    source,
                })?;
                match parse_footprint_file(&text, &library, &meta.path) {
                    Ok(Some(footprint)) => footprints.push(footprint),
                    Ok(None) => stats.skipped_files += 1,
                    Err(message) => {
                        stats.skipped_files += 1;
                        let _ = message;
                    }
                }
                stats.parsed_files += 1;
                files.push(meta);
            }
        }
    }
    if options.include_models && models_dir.is_dir() {
        let mut model_files = Vec::new();
        collect_model_files(&models_dir, &mut model_files)?;
        model_files.sort();
        for path in model_files {
            let Some(meta) = source_file(&path, "model")? else {
                continue;
            };
            let extension = path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_owned();
            let library = path
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .trim_end_matches(".3dshapes")
                .to_owned();
            models.push(IndexedModel {
                library,
                name,
                extension,
                path: meta.path.clone(),
            });
            files.push(meta);
        }
        stats.models = models.len();
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let index = KicadLibraryIndex {
        format_version: INDEX_FORMAT_VERSION,
        kicad_root: kicad_root.display().to_string(),
        generated_at: Utc::now().to_rfc3339(),
        symbols,
        footprints,
        models,
        files,
    };
    stats.symbols = index.symbols.len();
    stats.footprints = index.footprints.len();
    stats.models = index.models.len();
    Ok((index, stats))
}

fn resolve_share_root(root: &Path) -> Result<PathBuf, IndexError> {
    for candidate in [root.join("share").join("kicad"), root.to_path_buf()] {
        if candidate.join("symbols").is_dir() || candidate.join("footprints").is_dir() {
            return Ok(candidate);
        }
    }
    Err(IndexError::MissingRoot(format!(
        "{} 下未找到 share/kicad/symbols 或 footprints",
        root.display()
    )))
}

fn selected(filter: &Option<Vec<String>>, library: &str) -> bool {
    match filter {
        None => true,
        Some(list) => list.iter().any(|name| name.eq_ignore_ascii_case(library)),
    }
}

fn source_file(path: &Path, kind: &str) -> Result<Option<SourceFile>, IndexError> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(IndexError::Io {
                path: path.display().to_string(),
                source,
            })
        }
    };
    let modified_secs = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    Ok(Some(SourceFile {
        path: path.to_string_lossy().replace('\\', "/"),
        kind: kind.to_owned(),
        size: metadata.len(),
        modified_secs,
    }))
}

fn sorted_files(directory: &Path, extension: &str) -> Result<Vec<PathBuf>, IndexError> {
    let mut files = Vec::new();
    let entries = fs::read_dir(directory).map_err(|source| IndexError::Io {
        path: directory.display().to_string(),
        source,
    })?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) == Some(extension) {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

fn sorted_dirs(directory: &Path) -> Result<Vec<PathBuf>, IndexError> {
    let mut dirs = Vec::new();
    let entries = fs::read_dir(directory).map_err(|source| IndexError::Io {
        path: directory.display().to_string(),
        source,
    })?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            dirs.push(path);
        }
    }
    dirs.sort();
    Ok(dirs)
}

fn collect_model_files(directory: &Path, out: &mut Vec<PathBuf>) -> Result<(), IndexError> {
    let entries = fs::read_dir(directory).map_err(|source| IndexError::Io {
        path: directory.display().to_string(),
        source,
    })?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_model_files(&path, out)?;
        } else if matches!(
            path.extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase())
                .as_deref(),
            Some("step" | "stp" | "wrl")
        ) {
            out.push(path);
        }
    }
    Ok(())
}

fn parse_symbol_library(
    text: &str,
    library: &str,
    source_path: &str,
) -> Result<Vec<IndexedSymbol>, String> {
    let root = parse_sexpr(text)?;
    if root.head() != Some("kicad_symbol_lib") {
        return Err("not a kicad_symbol_lib".to_owned());
    }
    let mut out = Vec::new();
    for symbol in root.children("symbol") {
        let Some(name) = symbol.get(1).and_then(SExpr::atom) else {
            continue;
        };
        let mut designator = String::new();
        for property in symbol.iter().filter_map(|item| item.child("property")) {
            if property.get(1).and_then(SExpr::atom) == Some("Reference") {
                if let Some(value) = property.get(2).and_then(SExpr::atom) {
                    designator = normalize_designator_prefix(value);
                }
            }
        }
        let mut pins = Vec::new();
        collect_pins(symbol, &mut pins);
        if pins.is_empty() {
            continue;
        }
        out.push(IndexedSymbol {
            library: library.to_owned(),
            name: name.to_owned(),
            designator,
            pins,
            source_path: source_path.to_owned(),
        });
    }
    Ok(out)
}

fn collect_pins(node: &[SExpr], pins: &mut Vec<SymbolPin>) {
    for child in node {
        let Some(list) = child.as_list() else {
            continue;
        };
        match list.first().and_then(SExpr::atom) {
            Some("pin") => {
                let Some(number) = list
                    .iter()
                    .find_map(|item| item.child("number"))
                    .and_then(|number| number.get(1))
                    .and_then(SExpr::atom)
                else {
                    continue;
                };
                let name = list
                    .iter()
                    .find_map(|item| item.child("name"))
                    .and_then(|name| name.get(1))
                    .and_then(SExpr::atom)
                    .unwrap_or("~")
                    .to_owned();
                let electrical_type = list
                    .get(1)
                    .and_then(SExpr::atom)
                    .unwrap_or("passive")
                    .to_owned();
                let at = list.iter().find_map(|item| item.child("at"));
                let (x, y, rotation) = at
                    .map(|at| {
                        (
                            at.get(1)
                                .and_then(SExpr::atom)
                                .and_then(|v| v.parse().ok())
                                .unwrap_or(0.0),
                            at.get(2)
                                .and_then(SExpr::atom)
                                .and_then(|v| v.parse().ok())
                                .unwrap_or(0.0),
                            at.get(3)
                                .and_then(SExpr::atom)
                                .and_then(|v| v.parse().ok())
                                .unwrap_or(0.0),
                        )
                    })
                    .unwrap_or((0.0, 0.0, 0.0));
                let length = list
                    .iter()
                    .find_map(|item| item.child("length"))
                    .and_then(|length| length.get(1))
                    .and_then(SExpr::atom)
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0.0);
                pins.push(SymbolPin {
                    number: number.to_owned(),
                    name,
                    electrical_type,
                    x_mm: x,
                    y_mm: y,
                    rotation_deg: rotation,
                    length_mm: length,
                    unit: None,
                });
            }
            Some("symbol") => collect_pins(&list[1..], pins),
            _ => {}
        }
    }
}

fn parse_footprint_file(
    text: &str,
    library: &str,
    source_path: &str,
) -> Result<Option<IndexedFootprint>, String> {
    let root = parse_sexpr(text)?;
    if root.head() != Some("footprint") {
        return Err("not a footprint".to_owned());
    }
    let Some(name) = root
        .as_list()
        .and_then(|items| items.get(1))
        .and_then(SExpr::atom)
    else {
        return Ok(None);
    };
    let mut pads = Vec::new();
    let mut model_refs = Vec::new();
    for child in root.as_list().unwrap_or(&[]) {
        let Some(list) = child.as_list() else {
            continue;
        };
        match list.first().and_then(SExpr::atom) {
            Some("pad") => {
                let number = list.get(1).and_then(SExpr::atom).unwrap_or("").to_owned();
                let pad_type = list.get(2).and_then(SExpr::atom).unwrap_or("smd");
                if pad_type == "np_thru_hole" {
                    // Mechanical holes are still pads in KiCad, but they do not
                    // carry a numbered electrical connection; keep only if the
                    // number is non-empty so count comparison stays exact.
                }
                let shape_name = list.get(3).and_then(SExpr::atom).unwrap_or("rect");
                let at = list.iter().find_map(|item| item.child("at"));
                let size = list.iter().find_map(|item| item.child("size"));
                let layers = list.iter().find_map(|item| item.child("layers"));
                let (x, y, rotation) = at
                    .map(|at| {
                        (
                            at.get(1)
                                .and_then(SExpr::atom)
                                .and_then(|v| v.parse().ok())
                                .unwrap_or(0.0),
                            at.get(2)
                                .and_then(SExpr::atom)
                                .and_then(|v| v.parse().ok())
                                .unwrap_or(0.0),
                            at.get(3)
                                .and_then(SExpr::atom)
                                .and_then(|v| v.parse().ok())
                                .unwrap_or(0.0),
                        )
                    })
                    .unwrap_or((0.0, 0.0, 0.0));
                let width: f64 = size
                    .and_then(|s| s.get(1))
                    .and_then(SExpr::atom)
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0.0);
                let height: f64 = size
                    .and_then(|s| s.get(2))
                    .and_then(SExpr::atom)
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(width);
                let layer_names: Vec<&str> = layers
                    .map(|layers| layers.iter().skip(1).filter_map(SExpr::atom).collect())
                    .unwrap_or_default();
                let layer = if layer_names.iter().any(|l| *l == "*.Cu" || *l == "F&B.Cu") {
                    PadLayer::Multi
                } else if layer_names.iter().any(|l| l.starts_with("B.")) {
                    PadLayer::Bottom
                } else {
                    PadLayer::Top
                };
                let (drill, hole_slot_mm) = list
                    .iter()
                    .find_map(|item| item.child("drill"))
                    .map(|drill| {
                        let first_atom = drill.get(1).and_then(SExpr::atom);
                        if first_atom.is_some_and(|s| s.eq_ignore_ascii_case("oval")) {
                            let w = drill.get(2).and_then(SExpr::atom).and_then(|v| v.parse::<f64>().ok());
                            let h = drill.get(3).and_then(SExpr::atom).and_then(|v| v.parse::<f64>().ok());
                            (w, h)
                        } else {
                            let d = drill
                                .iter()
                                .skip(1)
                                .find_map(SExpr::atom)
                                .and_then(|v| v.parse::<f64>().ok());
                            (d, None)
                        }
                    })
                    .unwrap_or((None, None));
                let shape = match shape_name {
                    "circle" => PadShape::Round,
                    "oval" => PadShape::Ellipse,
                    "custom" => PadShape::Poly,
                    "roundrect" | "rect" | "trapezoid" => PadShape::Rect,
                    _ => PadShape::Rect,
                };
                if number.is_empty() {
                    // Unnumbered mechanical holes are not comparable to EasyEDA
                    // numbered pads; skip and the hard count check will flag it.
                    continue;
                }
                let hole_diameter_mm = if pad_type == "thru_hole" || layer.is_through_hole() {
                    drill.or(Some(width.min(height) * 0.5))
                } else {
                    None
                };
                pads.push(PadGeometry {
                    number,
                    x_mm: x,
                    y_mm: y,
                    rotation_deg: rotation,
                    width_mm: width,
                    height_mm: height,
                    shape,
                    layer,
                    hole_diameter_mm,
                    hole_slot_mm,
                });
            }
            Some("model") => {
                if let Some(path) = list.get(1).and_then(SExpr::atom) {
                    model_refs.push(path.to_owned());
                }
            }
            _ => {}
        }
    }
    if pads.is_empty() {
        return Ok(None);
    }
    Ok(Some(IndexedFootprint {
        library: library.to_owned(),
        name: name.to_owned(),
        pads,
        model_refs,
        source_path: source_path.to_owned(),
    }))
}

fn append_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut text = path.as_os_str().to_os_string();
    text.push(suffix);
    PathBuf::from(text)
}

/// A tiny in-memory library used by tests and demos when a full installation
/// is not available.
pub fn library_from_texts(
    root_label: &str,
    symbols: &[(&str, &str, &str)],
    footprints: &[(&str, &str, &str)],
) -> Result<KicadLibraryIndex, IndexError> {
    let mut index = KicadLibraryIndex {
        format_version: INDEX_FORMAT_VERSION,
        kicad_root: root_label.to_owned(),
        generated_at: Utc::now().to_rfc3339(),
        symbols: Vec::new(),
        footprints: Vec::new(),
        models: Vec::new(),
        files: Vec::new(),
    };
    for (library, path, text) in symbols {
        index.symbols.extend(
            parse_symbol_library(text, library, path).map_err(|message| IndexError::Parse {
                path: (*path).to_owned(),
                message,
            })?,
        );
    }
    for (library, path, text) in footprints {
        if let Some(fp) =
            parse_footprint_file(text, library, path).map_err(|message| IndexError::Parse {
                path: (*path).to_owned(),
                message,
            })?
        {
            index.footprints.push(fp);
        }
    }
    Ok(index)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lcsc_domain::{AssetKind, AssetMatch, MatchStatus};

    const R_SYMBOL: &str = r#"(kicad_symbol_lib (version 20231120) (generator "test")
      (symbol "R" (property "Reference" "R" (at 0 0 0))
        (symbol "R_0_1" (rectangle (start -1 -2.5) (end 1 2.5)))
        (symbol "R_1_1"
          (pin passive line (at 0 3.81 270) (length 1.27) (name "~" (effects (font (size 1.27 1.27)))) (number "1" (effects (font (size 1.27 1.27)))))
          (pin passive line (at 0 -3.81 90) (length 1.27) (name "~" (effects (font (size 1.27 1.27)))) (number "2" (effects (font (size 1.27 1.27)))))
        )))"#;

    const R_FOOTPRINT: &str = r#"(footprint "R_0603_1608Metric" (version 20240108) (generator "test") (layer "F.Cu")
      (pad "1" smd roundrect (at -0.825 0 0) (size 0.8 0.95) (layers "F.Cu" "F.Paste" "F.Mask") (roundrect_rratio 0.25))
      (pad "2" smd roundrect (at 0.825 0 0) (size 0.8 0.95) (layers "F.Cu" "F.Paste" "F.Mask") (roundrect_rratio 0.25))
      (model "${KICAD10_3DMODEL_DIR}/Resistor_SMD.3dshapes/R_0603_1608Metric.step" (offset (xyz 0 0 0)))
    )"#;

    const BAD_FP: &str = r#"(footprint "SOT-23-3" (version 20240108) (generator "test") (layer "F.Cu")
      (pad "1" smd rect (at -1 -1 0) (size 0.6 0.7) (layers "F.Cu" "F.Mask"))
      (pad "2" smd rect (at 1 -1 0) (size 0.6 0.7) (layers "F.Cu" "F.Mask"))
      (pad "3" smd rect (at 0 1 0) (size 0.6 0.7) (layers "F.Cu" "F.Mask"))
    )"#;

    #[test]
    fn parses_native_symbols_and_footprints_without_writing_sources() {
        let index = library_from_texts(
            "fixture",
            &[("Device", "fixture/Device.kicad_sym", R_SYMBOL)],
            &[(
                "Resistor_SMD",
                "fixture/Resistor_SMD.pretty/R_0603_1608Metric.kicad_mod",
                R_FOOTPRINT,
            )],
        )
        .unwrap();
        assert_eq!(index.symbols.len(), 1);
        assert_eq!(index.symbols[0].name, "R");
        assert_eq!(index.symbols[0].designator, "R");
        assert_eq!(index.symbols[0].pins.len(), 2);
        assert_eq!(index.footprints.len(), 1);
        assert_eq!(index.footprints[0].pads.len(), 2);
        assert_eq!(index.footprints[0].pads[0].layer, PadLayer::Top);
        assert!(index.footprints[0].pads[0].hole_diameter_mm.is_none());
        assert_eq!(index.footprints[0].model_refs.len(), 1);

        let target_symbol = SymbolGeometry {
            name: "0603WAF1002T5E".into(),
            designator: "R".into(),
            pins: vec![
                SymbolPin {
                    number: "1".into(),
                    name: "1".into(),
                    electrical_type: "IN".into(),
                    x_mm: -5.08,
                    y_mm: 0.0,
                    rotation_deg: 0.0,
                    length_mm: 2.54,
                    unit: None,
                },
                SymbolPin {
                    number: "2".into(),
                    name: "2".into(),
                    electrical_type: "IN".into(),
                    x_mm: 5.08,
                    y_mm: 0.0,
                    rotation_deg: 180.0,
                    length_mm: 2.54,
                    unit: None,
                },
            ],
        };
        let candidates = index.match_symbols(&target_symbol, "R", 5);
        assert_eq!(candidates.len(), 1);
        assert!(candidates[0].eligible_for_auto(), "{:?}", candidates[0]);
        let result = AssetMatch::from_candidates(AssetKind::Symbol, candidates, "native");
        assert_eq!(result.status, MatchStatus::KiCadMatched);
        assert!(result.selected.is_some());

        let target_fp = FootprintGeometry {
            name: "R0603".into(),
            pads: vec![
                PadGeometry {
                    number: "1".into(),
                    x_mm: -0.753364,
                    y_mm: 0.0,
                    rotation_deg: 0.0,
                    width_mm: 0.806475,
                    height_mm: 0.864006,
                    shape: PadShape::Rect,
                    layer: PadLayer::Top,
                    hole_diameter_mm: None,
                    hole_slot_mm: None,
                },
                PadGeometry {
                    number: "2".into(),
                    x_mm: 0.753364,
                    y_mm: 0.0,
                    rotation_deg: 0.0,
                    width_mm: 0.806475,
                    height_mm: 0.864006,
                    shape: PadShape::Rect,
                    layer: PadLayer::Top,
                    hole_diameter_mm: None,
                    hole_slot_mm: None,
                },
            ],
        };
        let candidates = index.match_footprints(&target_fp, Some("R0603"), 5);
        assert_eq!(candidates.len(), 1);
        assert!(candidates[0].eligible_for_auto(), "{:?}", candidates[0]);
    }

    #[test]
    fn manual_search_returns_native_candidates_and_review_gate_blocks_fallback() {
        let index = library_from_texts(
            "fixture",
            &[("Device", "Device.kicad_sym", R_SYMBOL)],
            &[(
                "Package_TO_SOT_SMD",
                "Package_TO_SOT_SMD.pretty/SOT-23-3.kicad_mod",
                BAD_FP,
            )],
        )
        .unwrap();
        assert_eq!(index.search_footprints("sot-23", 10).len(), 1);
        let target = FootprintGeometry {
            name: "SOT-23-3".into(),
            pads: vec![
                PadGeometry {
                    number: "1".into(),
                    x_mm: -0.95,
                    y_mm: -0.95,
                    rotation_deg: 0.0,
                    width_mm: 0.6,
                    height_mm: 0.7,
                    shape: PadShape::Rect,
                    layer: PadLayer::Top,
                    hole_diameter_mm: None,
                    hole_slot_mm: None,
                },
                PadGeometry {
                    number: "2".into(),
                    x_mm: 0.95,
                    y_mm: -0.95,
                    rotation_deg: 0.0,
                    width_mm: 0.6,
                    height_mm: 0.7,
                    shape: PadShape::Rect,
                    layer: PadLayer::Top,
                    hole_diameter_mm: None,
                    hole_slot_mm: None,
                },
                PadGeometry {
                    number: "3".into(),
                    x_mm: 0.0,
                    y_mm: 0.95,
                    rotation_deg: 0.0,
                    width_mm: 0.6,
                    height_mm: 0.7,
                    shape: PadShape::Rect,
                    layer: PadLayer::Top,
                    hole_diameter_mm: None,
                    hole_slot_mm: None,
                },
            ],
        };
        let candidates = index.match_footprints(&target, Some("SOT-23-3"), 5);
        assert_eq!(candidates.len(), 1);
        // A slight geometry mismatch still leaves a reviewable native result.
        let result = AssetMatch::from_candidates(AssetKind::Footprint, candidates, "native");
        if result.requires_confirmation {
            assert_eq!(result.status, MatchStatus::PendingUser);
            assert!(!result.fallback_is_unlocked());
        } else {
            assert_eq!(result.status, MatchStatus::KiCadMatched);
        }
        let empty = AssetMatch::from_candidates(AssetKind::Footprint, vec![], "无候选");
        assert!(empty.fallback_is_unlocked());
    }

    #[test]
    fn binary_sidecar_round_trips_and_matches_json() {
        let dir = tempfile::tempdir().unwrap();
        let json_path = dir.path().join("kicad-index.json");
        let bin_path = binary_sidecar_path(&json_path);
        let index = library_from_texts(
            "demo",
            &[("Device", "Device.kicad_sym", "(kicad_symbol_lib (version 20231120) (symbol \"R\" (property \"Reference\" \"R\") (symbol \"R_1_1\" (pin passive line (at 0 2.54 270) (length 1.27) (name \"~\" (effects (font (size 1.27 1.27)))) (number \"1\" (effects (font (size 1.27 1.27))))) (pin passive line (at 0 -2.54 90) (length 1.27) (name \"~\" (effects (font (size 1.27 1.27)))) (number \"2\" (effects (font (size 1.27 1.27))))))))")],
            &[("Resistor_SMD", "R_0603.kicad_mod", "(footprint \"R_0603\" (layer \"F.Cu\") (pad \"1\" smd rect (at -0.8 0) (size 0.8 0.9) (layers \"F.Cu\")) (pad \"2\" smd rect (at 0.8 0) (size 0.8 0.9) (layers \"F.Cu\")))")],
        )
        .unwrap();
        index.save(&json_path).unwrap();
        assert!(bin_path.is_file());

        let loaded = KicadLibraryIndex::load(&json_path).unwrap();
        assert_eq!(loaded.symbols, index.symbols);
        assert_eq!(loaded.footprints, index.footprints);

        let loaded_direct = KicadLibraryIndex::load(&bin_path).unwrap();
        assert_eq!(loaded_direct.symbols, index.symbols);
        assert_eq!(loaded_direct.footprints, index.footprints);
    }
}
