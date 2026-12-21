use std::path::{Path, PathBuf};

use lcsc_domain::{parse_catalog_prices, CatalogPart, LibraryType};
use rusqlite::types::ValueRef;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use crate::CatalogError;

mod browse;

const PARTS_COLUMNS: [&str; 12] = [
    "LCSC Part",
    "First Category",
    "Second Category",
    "MFR.Part",
    "Package",
    "Solder Joint",
    "Manufacturer",
    "Library Type",
    "Description",
    "Datasheet",
    "Price",
    "Stock",
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogMeta {
    pub filename: String,
    pub size: i64,
    pub partcount: i64,
    pub date: String,
    pub last_update: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CategoryCount {
    pub first: String,
    pub second: String,
    pub count: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SortBy {
    #[default]
    Relevance,
    StockDesc,
    PriceAsc,
    PriceDesc,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchQuery {
    pub keyword: Option<String>,
    pub first_category: Option<String>,
    pub second_category: Option<String>,
    pub package: Option<String>,
    /// Multi-select package facet (upstream `Package` column).
    #[serde(default)]
    pub packages: Vec<String>,
    /// Multi-select manufacturer facet (upstream `Manufacturer` column).
    #[serde(default)]
    pub manufacturers: Vec<String>,
    pub library_types: Vec<LibraryType>,
    pub in_stock_only: bool,
    pub min_price: Option<f64>,
    pub max_price: Option<f64>,
    pub sort: SortBy,
    pub limit: usize,
    pub offset: usize,
}

impl Default for SearchQuery {
    fn default() -> Self {
        Self {
            keyword: None,
            first_category: None,
            second_category: None,
            package: None,
            packages: Vec::new(),
            manufacturers: Vec::new(),
            library_types: Vec::new(),
            in_stock_only: false,
            min_price: None,
            max_price: None,
            sort: SortBy::Relevance,
            limit: 50,
            offset: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchResult {
    pub total: usize,
    pub offset: usize,
    pub limit: usize,
    pub rows: Vec<CatalogPart>,
    pub backend: String,
}

/// Read-only view over an upstream pre-built catalog file.
#[derive(Debug)]
pub struct CatalogDb {
    conn: Connection,
    path: PathBuf,
    browse: Option<browse::BrowseIndex>,
}

impl CatalogDb {
    /// Open and validate a catalog without ever modifying its contents.
    pub fn open_read_only(path: impl AsRef<Path>) -> Result<Self, CatalogError> {
        let path = path.as_ref();
        if !path.is_file() {
            return Err(CatalogError::InvalidDatabase(format!(
                "文件不存在：{}",
                path.display()
            )));
        }
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(std::time::Duration::from_secs(3))?;
        // Read-only catalog queries must not depend on the process TEMP
        // directory: large GROUP BY / ORDER BY operations can otherwise fail
        // with "unable to open database file" under sandboxed/restricted temp
        // environments.  Keeping SQLite temp b-trees in memory is safe for
        // this read-only index and also avoids leaving temp files behind.
        conn.execute_batch("PRAGMA temp_store=MEMORY;")?;
        let db = Self {
            conn,
            path: path.to_owned(),
            browse: None,
        };
        db.validate()?;
        Ok(db)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Allows a newer UI request to stop a running SQLite statement without
    /// moving the connection off the worker thread.
    pub fn interrupt_callback(&self) -> impl Fn() + Send + 'static {
        let handle = self.conn.get_interrupt_handle();
        move || handle.interrupt()
    }

    pub fn validate(&self) -> Result<(), CatalogError> {
        let parts_sql: Option<String> = self
            .conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type='table' AND name='parts'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let Some(parts_sql) = parts_sql else {
            return Err(CatalogError::InvalidDatabase(
                "缺少 parts 虚拟表".to_owned(),
            ));
        };
        let normalized = parts_sql.to_ascii_lowercase();
        if !normalized.contains("using fts5") || !normalized.contains("trigram") {
            return Err(CatalogError::InvalidDatabase(
                "parts 不是使用 trigram 的 FTS5 虚拟表".to_owned(),
            ));
        }
        let mut stmt = self.conn.prepare("PRAGMA table_info('parts')")?;
        let columns: Vec<String> = stmt
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<Result<_, _>>()?;
        for required in PARTS_COLUMNS {
            if !columns.iter().any(|c| c == required) {
                return Err(CatalogError::InvalidDatabase(format!(
                    "parts 缺少列 {required}"
                )));
            }
        }
        for required in ["mapping", "meta", "categories"] {
            let present: Option<String> = self
                .conn
                .query_row(
                    "SELECT name FROM sqlite_master WHERE type='table' AND name=?1",
                    params![required],
                    |r| r.get(0),
                )
                .optional()?;
            if present.is_none() {
                return Err(CatalogError::InvalidDatabase(format!(
                    "缺少辅助表 {required}"
                )));
            }
        }
        // Force SQLite to prepare a real query against every column we use.
        let _ = self
            .conn
            .prepare("SELECT rowid, 'LCSC Part', 'First Category', 'Second Category', 'MFR.Part', Package, 'Solder Joint', Manufacturer, 'Library Type', Description, Datasheet, Price, Stock FROM parts LIMIT 1")?;
        Ok(())
    }

    /// Full SQLite page integrity check.  This is linear in file size, so it is
    /// run on an update candidate and by explicit diagnostics rather than on
    /// every read-only UI/search open.
    pub fn validate_integrity(&self) -> Result<(), CatalogError> {
        let check: String = self
            .conn
            .query_row("PRAGMA quick_check(1)", [], |r| r.get(0))
            .optional()?
            .unwrap_or_else(|| "missing".to_owned());
        if check != "ok" {
            return Err(CatalogError::InvalidDatabase(format!(
                "SQLite 完整性检查失败：{check}"
            )));
        }
        Ok(())
    }

    pub fn meta(&self) -> Result<Option<CatalogMeta>, CatalogError> {
        let meta = self
            .conn
            .query_row(
                "SELECT filename, size, partcount, date, last_update FROM meta LIMIT 1",
                [],
                |row| {
                    Ok(CatalogMeta {
                        filename: row.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        size: row.get::<_, Option<i64>>(1)?.unwrap_or(0),
                        partcount: row.get::<_, Option<i64>>(2)?.unwrap_or(0),
                        date: row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                        last_update: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
                    })
                },
            )
            .optional()?;
        Ok(meta)
    }

    pub fn row_count(&self) -> Result<u64, CatalogError> {
        Ok(self
            .conn
            .query_row("SELECT count(*) FROM parts", [], |r| r.get::<_, i64>(0))? as u64)
    }

    pub fn categories(&self) -> Result<Vec<CategoryCount>, CatalogError> {
        let mut stmt = self.conn.prepare(
            r#"SELECT COALESCE("First Category",''), COALESCE("Second Category",''), count(*)
               FROM parts GROUP BY 1,2 ORDER BY 1,2"#,
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(CategoryCount {
                    first: r.get(0)?,
                    second: r.get(1)?,
                    count: r.get::<_, i64>(2)? as u64,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get(&self, lcsc: &str) -> Result<Option<CatalogPart>, CatalogError> {
        let code = lcsc.trim().to_ascii_uppercase();
        let mut stmt = self.conn.prepare(
            r#"SELECT "LCSC Part","First Category","Second Category","MFR.Part",Package,
                      "Solder Joint",Manufacturer,"Library Type",Description,Datasheet,Price,Stock
               FROM parts WHERE upper("LCSC Part")=?1 LIMIT 2"#,
        )?;
        let mut rows = stmt.query_map(params![code], part_from_row)?;
        match rows.next() {
            Some(row) => Ok(Some(row?)),
            None => Ok(None),
        }
    }

    /// Search the catalog and return deterministic, filter-consistent results.
    ///
    /// FTS5 handles keyword queries of at least three characters.  Very short
    /// keywords fall back to bounded LIKE matching; structured price ranges
    /// are applied in Rust after all indexed SQL filters.
    pub fn search(&self, query: &SearchQuery) -> Result<SearchResult, CatalogError> {
        if let (Some(min), Some(max)) = (query.min_price, query.max_price) {
            if !min.is_finite() || !max.is_finite() || min < 0.0 || max < min {
                return Err(CatalogError::InvalidDatabase(
                    "价格区间无效：最小值必须小于等于最大值且非负".to_owned(),
                ));
            }
        }
        let limit = query.limit.clamp(1, 500);
        let offset = query.offset;
        if let Some(page) = self
            .browse
            .as_ref()
            .map(|index| index.page(&self.conn, query, limit))
            .transpose()?
            .flatten()
        {
            // Use one read transaction for a page or 500-row facet sample.
            // Otherwise each rowid lookup can reacquire the file lock.
            let snapshot = self.conn.unchecked_transaction()?;
            let mut statement = snapshot.prepare_cached(
                r#"SELECT "LCSC Part","First Category","Second Category","MFR.Part",Package,
                          "Solder Joint",Manufacturer,"Library Type",Description,Datasheet,Price,Stock
                   FROM parts WHERE rowid=?1"#,
            )?;
            let rows = page
                .ids
                .iter()
                .map(|id| statement.query_row([id], part_from_row))
                .collect::<Result<Vec<_>, _>>()?;
            drop(statement);
            snapshot.commit()?;
            return Ok(SearchResult {
                total: page.total,
                offset,
                limit,
                rows,
                backend: "category-index".to_owned(),
            });
        }
        let keyword = query
            .keyword
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let mut sql = String::from(
            r#"SELECT "LCSC Part","First Category","Second Category","MFR.Part",Package,
                      "Solder Joint",Manufacturer,"Library Type",Description,Datasheet,Price,Stock
               FROM parts WHERE 1=1"#,
        );
        let mut args: Vec<rusqlite::types::Value> = Vec::new();
        let mut uses_fts = false;
        let mut uses_like = false;
        let mut exact_lcsc: Option<String> = None;

        if let Some(keyword) = keyword {
            let tokens = fts_tokens(keyword);
            if let Some(expression) = fts_expression(&tokens) {
                sql.push_str(" AND parts MATCH ?");
                args.push(expression.into());
                uses_fts = true;
                if is_lcsc_shape(keyword) {
                    exact_lcsc = Some(keyword.to_ascii_uppercase());
                }
            } else if !tokens.is_empty() {
                // Trigram FTS cannot index a one/two-character token.  A
                // bounded LIKE over text columns keeps e.g. `1%` searchable.
                for token in tokens {
                    sql.push_str(
                        r#" AND ("LCSC Part" LIKE ? ESCAPE '\' OR "First Category" LIKE ? ESCAPE '\'
                            OR "Second Category" LIKE ? ESCAPE '\' OR "MFR.Part" LIKE ? ESCAPE '\'
                            OR Package LIKE ? ESCAPE '\' OR Manufacturer LIKE ? ESCAPE '\'
                            OR Description LIKE ? ESCAPE '\' OR Datasheet LIKE ? ESCAPE '\')"#,
                    );
                    let pattern = format!("%{}%", escape_like(&token));
                    for _ in 0..8 {
                        args.push(pattern.clone().into());
                    }
                    uses_like = true;
                }
            }
        }
        if let Some(first) = query
            .first_category
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            sql.push_str(r#" AND "First Category" = ? COLLATE NOCASE"#);
            args.push(first.trim().to_owned().into());
        }
        if let Some(second) = query
            .second_category
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            sql.push_str(r#" AND "Second Category" = ? COLLATE NOCASE"#);
            args.push(second.trim().to_owned().into());
        }
        if let Some(package) = query.package.as_deref().filter(|s| !s.trim().is_empty()) {
            sql.push_str(" AND Package = ? COLLATE NOCASE");
            args.push(package.trim().to_owned().into());
        }
        if !query.packages.is_empty() {
            sql.push_str(" AND Package IN (");
            for (index, package) in query.packages.iter().enumerate() {
                if index > 0 {
                    sql.push(',');
                }
                sql.push('?');
                args.push(package.clone().into());
            }
            sql.push(')');
        }
        if !query.manufacturers.is_empty() {
            sql.push_str(" AND Manufacturer IN (");
            for (index, manufacturer) in query.manufacturers.iter().enumerate() {
                if index > 0 {
                    sql.push(',');
                }
                sql.push('?');
                args.push(manufacturer.clone().into());
            }
            sql.push(')');
        }
        if !query.library_types.is_empty() {
            sql.push_str(r#" AND lower("Library Type") IN ("#);
            for (index, lib) in query.library_types.iter().enumerate() {
                if index > 0 {
                    sql.push(',');
                }
                sql.push('?');
                args.push(lib.as_catalog_str().to_ascii_lowercase().into());
            }
            sql.push(')');
        }
        if query.in_stock_only {
            sql.push_str(" AND CAST(Stock AS INTEGER) > 0");
        }

        let has_price_filter = query.min_price.is_some() || query.max_price.is_some();
        let price_sort = matches!(query.sort, SortBy::PriceAsc | SortBy::PriceDesc);
        let in_rust_postprocess = has_price_filter || price_sort;

        let backend_label = if uses_fts {
            "sqlite-fts5-trigram"
        } else if uses_like {
            "sqlite-like"
        } else {
            "sqlite-scan"
        }
        .to_owned();

        if in_rust_postprocess {
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(args.iter()), part_from_row)?;
            let mut all = Vec::new();
            for row in rows {
                let part = row?;
                if let Some(min) = query.min_price {
                    if part.lowest_price().map_or(true, |p| p < min) {
                        continue;
                    }
                }
                if let Some(max) = query.max_price {
                    if part.lowest_price().map_or(true, |p| p > max) {
                        continue;
                    }
                }
                all.push(part);
            }
            if query.sort == SortBy::PriceAsc {
                all.sort_by(|a, b| {
                    a.lowest_price()
                        .partial_cmp(&b.lowest_price())
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| a.lcsc.cmp(&b.lcsc))
                });
            } else if query.sort == SortBy::PriceDesc {
                all.sort_by(|a, b| {
                    b.lowest_price()
                        .partial_cmp(&a.lowest_price())
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| a.lcsc.cmp(&b.lcsc))
                });
            } else if query.sort == SortBy::StockDesc {
                all.sort_by(|a, b| b.stock.cmp(&a.stock).then_with(|| a.lcsc.cmp(&b.lcsc)));
            } else if uses_fts {
                all.sort_by_key(|p| {
                    if Some(&p.lcsc) == exact_lcsc.as_ref() {
                        0
                    } else {
                        1
                    }
                });
            }
            let total = all.len();
            let rows = all.into_iter().skip(offset).take(limit).collect();
            return Ok(SearchResult {
                total,
                offset,
                limit,
                rows,
                backend: format!("{backend_label}+rust-filter"),
            });
        }

        let count_sql = format!("SELECT count(*) FROM ({sql})");
        let total: i64 =
            self.conn
                .query_row(&count_sql, rusqlite::params_from_iter(args.iter()), |r| {
                    r.get(0)
                })?;

        match query.sort {
            SortBy::Relevance if uses_fts => {
                if let Some(exact) = &exact_lcsc {
                    sql.push_str(
                        r#" ORDER BY CASE WHEN upper("LCSC Part")=? THEN 0 ELSE 1 END, bm25(parts) ASC, "LCSC Part" ASC"#,
                    );
                    args.push(exact.clone().into());
                } else {
                    sql.push_str(r#" ORDER BY bm25(parts) ASC, "LCSC Part" ASC"#);
                }
            }
            SortBy::StockDesc => {
                sql.push_str(r#" ORDER BY CAST(Stock AS INTEGER) DESC, "LCSC Part" ASC"#);
            }
            _ => {
                sql.push_str(r#" ORDER BY "LCSC Part" ASC"#);
            }
        }
        sql.push_str(" LIMIT ? OFFSET ?");
        args.push((limit as i64).into());
        args.push((offset as i64).into());
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(args.iter()), part_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(SearchResult {
            total: total.max(0) as usize,
            offset,
            limit,
            rows,
            backend: backend_label,
        })
    }
}

fn part_from_row(row: &Row<'_>) -> rusqlite::Result<CatalogPart> {
    let prices_raw = row_text(row, 10)?;
    let stock_raw = row_text(row, 11)?;
    Ok(CatalogPart {
        lcsc: row_text(row, 0)?,
        first_category: row_text(row, 1)?,
        second_category: row_text(row, 2)?,
        mpn: row_text(row, 3)?,
        package: row_text(row, 4)?,
        solder_joint: row_text(row, 5)?,
        manufacturer: row_text(row, 6)?,
        library_type: LibraryType::parse(&row_text(row, 7)?),
        description: row_text(row, 8)?,
        datasheet: row_text(row, 9)?,
        price_breaks: parse_catalog_prices(&prices_raw),
        stock: parse_stock(&stock_raw),
    })
}

/// SQLite is dynamically typed; real upstream rows store `Solder Joint` as an
/// integer even though the schema description is textual.  Convert every
/// scalar storage class deterministically instead of failing a whole search.
fn row_text(row: &Row<'_>, index: usize) -> rusqlite::Result<String> {
    Ok(match row.get_ref(index)? {
        ValueRef::Null => String::new(),
        ValueRef::Integer(value) => value.to_string(),
        ValueRef::Real(value) => value.to_string(),
        ValueRef::Text(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        ValueRef::Blob(bytes) => String::from_utf8_lossy(bytes).into_owned(),
    })
}

fn parse_stock(raw: &str) -> u32 {
    let trimmed = raw.trim();
    trimmed
        .parse::<u64>()
        .ok()
        .or_else(|| {
            trimmed
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && *v >= 0.0)
                .map(|v| v as u64)
        })
        .unwrap_or(0)
        .min(u32::MAX as u64) as u32
}

fn fts_expression(tokens: &[String]) -> Option<String> {
    if tokens.is_empty() || tokens.iter().any(|t| t.chars().count() < 3) {
        return None;
    }
    let expression = tokens
        .iter()
        .map(|token| format!("\"{}\"", token.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" AND ");
    Some(expression)
}

fn fts_tokens(query: &str) -> Vec<String> {
    query
        .split_whitespace()
        .map(|token| {
            token
                .trim_matches(|c: char| c == '"' || c == '\'')
                .trim()
                .to_owned()
        })
        .filter(|token| !token.is_empty())
        .collect()
}

fn escape_like(raw: &str) -> String {
    raw.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

pub fn is_lcsc_shape(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.len() >= 2
        && trimmed.starts_with(['C', 'c'])
        && trimmed[1..].bytes().all(|b| b.is_ascii_digit())
}

/// Create an empty catalog with the exact upstream schema.  Used by `init`
/// development flows and test fixtures; production catalogs come from the
/// public upstream distribution.
pub fn initialize_empty_catalog(path: impl AsRef<Path>) -> Result<(), CatalogError> {
    let path = path.as_ref();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let conn = Connection::open(path)?;
    conn.execute_batch(
        r#"
        PRAGMA journal_mode=DELETE;
        CREATE VIRTUAL TABLE parts USING fts5 (
            'LCSC Part',
            'First Category',
            'Second Category',
            'MFR.Part',
            'Package',
            'Solder Joint' unindexed,
            'Manufacturer',
            'Library Type',
            'Description',
            'Datasheet' unindexed,
            'Price' unindexed,
            'Stock' unindexed
        , tokenize="trigram");
        CREATE TABLE mapping ('footprint','value','LCSC');
        CREATE TABLE meta ('filename','size','partcount','date','last_update');
        CREATE TABLE categories ('First Category','Second Category');
        "#,
    )?;
    Ok(())
}

/// Insert a complete row.  Only used by fixture/demo builders.
pub fn insert_catalog_row(path: impl AsRef<Path>, part: &CatalogPart) -> Result<(), CatalogError> {
    let conn = Connection::open(path)?;
    let prices: Vec<serde_json::Value> = part
        .price_breaks
        .iter()
        .map(|p| {
            serde_json::json!({
                "qFrom": p.start,
                "qTo": p.end.map(|v| v as i64).unwrap_or(-1),
                "price": p.price
            })
        })
        .collect();
    conn.execute(
        "INSERT INTO parts VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
        params![
            part.lcsc,
            part.first_category,
            part.second_category,
            part.mpn,
            part.package,
            part.solder_joint,
            part.manufacturer,
            part.library_type.as_catalog_str(),
            part.description,
            part.datasheet,
            serde_json::to_string(&prices).unwrap_or_else(|_| "[]".to_owned()),
            part.stock.to_string(),
        ],
    )?;
    Ok(())
}

pub fn write_meta(path: impl AsRef<Path>, meta: &CatalogMeta) -> Result<(), CatalogError> {
    let conn = Connection::open(path)?;
    conn.execute("DELETE FROM meta", [])?;
    conn.execute(
        "INSERT INTO meta VALUES (?1,?2,?3,?4,?5)",
        params![
            meta.filename,
            meta.size,
            meta.partcount,
            meta.date,
            meta.last_update
        ],
    )?;
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use lcsc_domain::PriceBreak;
    use tempfile::tempdir;

    pub(crate) fn sample(
        lcsc: &str,
        mpn: &str,
        package: &str,
        stock: u32,
        price: f64,
        lib: LibraryType,
        description: &str,
    ) -> CatalogPart {
        CatalogPart {
            lcsc: lcsc.to_owned(),
            first_category: "Resistors".to_owned(),
            second_category: "Chip Resistor - Surface Mount".to_owned(),
            mpn: mpn.to_owned(),
            package: package.to_owned(),
            solder_joint: "".to_owned(),
            manufacturer: "UNI-ROYAL(Uniroyal Elec)".to_owned(),
            library_type: lib,
            description: description.to_owned(),
            datasheet: "https://example.invalid/ds.pdf".to_owned(),
            price_breaks: vec![
                PriceBreak {
                    start: 1,
                    end: Some(999),
                    price,
                },
                PriceBreak {
                    start: 1000,
                    end: None,
                    price: price * 0.8,
                },
            ],
            stock,
        }
    }

    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let dir = tempdir().unwrap();
        let path = dir.path().join("catalog.db");
        initialize_empty_catalog(&path).unwrap();
        insert_catalog_row(
            &path,
            &sample(
                "C25804",
                "0603WAF1002T5E",
                "0603",
                41_624_731,
                0.0017,
                LibraryType::Basic,
                "Thick Film Resistor 10kΩ ±1% 100mW 75V",
            ),
        )
        .unwrap();
        insert_catalog_row(
            &path,
            &sample(
                "C25805",
                "0603WAF1003T5E",
                "0603",
                12_000,
                0.0020,
                LibraryType::Extended,
                "Thick Film Resistor 100kΩ ±1% 100mW",
            ),
        )
        .unwrap();
        insert_catalog_row(
            &path,
            &sample(
                "C2132",
                "2SA812",
                "SOT-23-3",
                2500,
                0.089,
                LibraryType::Extended,
                "Bipolar Transistor PNP 50V 100mA",
            ),
        )
        .unwrap();
        insert_catalog_row(
            &path,
            &sample(
                "C10001",
                "CAP0603",
                "0603",
                0,
                0.005,
                LibraryType::Preferred,
                "MLCC Capacitor 100nF 50V",
            ),
        )
        .unwrap();
        write_meta(
            &path,
            &CatalogMeta {
                filename: "catalog.db".into(),
                size: 12345,
                partcount: 4,
                date: "2026-12-18".into(),
                last_update: "2026-12-18T12:00:00Z".into(),
            },
        )
        .unwrap();
        (dir, path)
    }

    #[test]
    fn browse_index_matches_sql_for_categories_pages_and_filtered_fallback() {
        let (_dir, path) = fixture();
        let mut part = sample("C001", "A", "SOP", 12000, 0.03, LibraryType::Basic, "tie");
        part.second_category = "Other".into();
        insert_catalog_row(&path, &part).unwrap();
        let plain = CatalogDb::open_read_only(&path).unwrap();
        let mut indexed = CatalogDb::open_read_only(&path).unwrap();
        assert_eq!(
            plain.categories().unwrap(),
            indexed.prepare_browse_index().unwrap()
        );
        for child in [None, Some("other"), Some("Chip Resistor - Surface Mount")] {
            for in_stock_only in [true, false] {
                for offset in [0, 1, 2, 4, 10] {
                    let query = SearchQuery {
                        first_category: Some(" RESISTORS ".into()),
                        second_category: child.map(String::from),
                        in_stock_only,
                        offset,
                        limit: 2,
                        sort: SortBy::StockDesc,
                        ..Default::default()
                    };
                    let mut expected = plain.search(&query).unwrap();
                    expected.backend = "category-index".into();
                    assert_eq!(expected, indexed.search(&query).unwrap());
                    for filtered in [
                        SearchQuery {
                            packages: vec!["0603".into()],
                            ..query.clone()
                        },
                        SearchQuery {
                            max_price: Some(0.02),
                            ..query.clone()
                        },
                        SearchQuery {
                            sort: SortBy::Relevance,
                            ..query.clone()
                        },
                    ] {
                        let mut expected = plain.search(&filtered).unwrap();
                        expected.backend = "category-index".into();
                        assert_eq!(expected, indexed.search(&filtered).unwrap());
                    }
                }
            }
        }
    }

    #[test]
    fn disk_index_reopens_invalidates_and_preserves_query_order() {
        let (dir, path) = fixture();
        let cache = dir.path().join("picker");
        let mut part = sample(
            "C0000",
            "TEST_02",
            "0603",
            12000,
            0.002,
            LibraryType::Basic,
            "测试 1% 10k",
        );
        part.price_breaks.clear();
        part.datasheet = "https://example.invalid/unique-model/C0000".into();
        insert_catalog_row(&path, &part).unwrap();
        let mut db = CatalogDb::open_read_only(&path).unwrap();
        let (counts, hit) = db.prepare_cached_browse_index(&cache).unwrap();
        assert!(!hit);
        drop(db);
        let mut cached = CatalogDb::open_read_only(&path).unwrap();
        assert_eq!(
            cached.prepare_cached_browse_index(&cache).unwrap(),
            (counts, true)
        );
        let reference = CatalogDb::open_read_only(&path).unwrap();
        for keyword in [
            "",
            "0603",
            "0603 1%",
            "%",
            "_",
            "测试",
            "10K",
            "C25804",
            "te unique",
            "id/",
            "c0",
        ] {
            for sort in [
                SortBy::PriceAsc,
                SortBy::PriceDesc,
                SortBy::Relevance,
                SortBy::StockDesc,
            ] {
                for min_price in [None, Some(0.001)] {
                    let q = SearchQuery {
                        keyword: Some(keyword.into()),
                        sort,
                        min_price,
                        ..Default::default()
                    };
                    let actual = cached.search(&q).unwrap();
                    let expected = reference.search(&q).unwrap();
                    assert_eq!(actual.total, expected.total, "{q:?}");
                    assert_eq!(actual.rows, expected.rows, "{q:?}");
                }
            }
        }
        drop(cached);
        drop(reference);
        part.lcsc = "C0001".into();
        insert_catalog_row(&path, &part).unwrap();
        let mut updated = CatalogDb::open_read_only(&path).unwrap();
        let (counts, hit) = updated.prepare_cached_browse_index(&cache).unwrap();
        assert!(!hit);
        assert_eq!(counts.iter().map(|c| c.count).sum::<u64>(), 6);
        drop(updated);
        std::fs::write(cache.join("browse-v1.bin"), b"incomplete").unwrap();
        let mut recovered = CatalogDb::open_read_only(&path).unwrap();
        assert_eq!(
            recovered.prepare_cached_browse_index(&cache).unwrap(),
            (counts, false)
        );
    }

    #[test]
    fn opens_and_validates_schema() {
        let (_dir, path) = fixture();
        let db = CatalogDb::open_read_only(&path).unwrap();
        assert_eq!(db.row_count().unwrap(), 4);
        let meta = db.meta().unwrap().unwrap();
        assert_eq!(meta.partcount, 4);
        assert_eq!(meta.date, "2026-12-18");
        assert_eq!(db.get("c25804").unwrap().unwrap().mpn, "0603WAF1002T5E");
        assert_eq!(
            db.get("C25804").unwrap().unwrap().price_at(1500),
            Some(0.00136)
        );
    }

    #[test]
    fn exact_lcsc_ranks_first() {
        let (_dir, path) = fixture();
        let db = CatalogDb::open_read_only(&path).unwrap();
        let result = db
            .search(&SearchQuery {
                keyword: Some("C25804".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(result.total, 1);
        assert_eq!(result.rows[0].lcsc, "C25804");
        assert_eq!(result.backend, "sqlite-fts5-trigram");
        let result = db
            .search(&SearchQuery {
                keyword: Some("0603 10k".into()),
                ..Default::default()
            })
            .unwrap();
        assert!(result.rows.iter().any(|p| p.lcsc == "C25804"));
        assert_eq!(result.backend, "sqlite-fts5-trigram");
    }

    #[test]
    fn filters_and_price_range_are_consistent() {
        let (_dir, path) = fixture();
        let db = CatalogDb::open_read_only(&path).unwrap();
        let q = SearchQuery {
            keyword: Some("0603".into()),
            package: Some("0603".into()),
            in_stock_only: true,
            min_price: Some(0.0015),
            max_price: Some(0.01),
            sort: SortBy::PriceAsc,
            ..Default::default()
        };
        let result = db.search(&q).unwrap();
        let codes: Vec<_> = result.rows.iter().map(|r| r.lcsc.as_str()).collect();
        assert_eq!(codes, vec!["C25805"]);
        assert_eq!(result.total, 1);
        assert_eq!(result.backend, "sqlite-fts5-trigram+rust-filter");
        let libs = SearchQuery {
            library_types: vec![LibraryType::Preferred],
            in_stock_only: false,
            ..Default::default()
        };
        let result = db.search(&libs).unwrap();
        assert_eq!(result.rows[0].lcsc, "C10001");
    }

    #[test]
    fn short_keyword_falls_back_to_like() {
        let (_dir, path) = fixture();
        let db = CatalogDb::open_read_only(&path).unwrap();
        let result = db
            .search(&SearchQuery {
                keyword: Some("1%".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(result.total, 2);
        assert_eq!(result.backend, "sqlite-like");
        // Percent is a literal, not a wildcard.
        let result = db
            .search(&SearchQuery {
                keyword: Some("100%".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(result.total, 0);
    }

    #[test]
    fn browse_empty_keyword_with_category_and_stock() {
        let (_dir, path) = fixture();
        let db = CatalogDb::open_read_only(&path).unwrap();
        let result = db
            .search(&SearchQuery {
                in_stock_only: true,
                sort: SortBy::StockDesc,
                limit: 2,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(result.total, 3);
        assert_eq!(result.rows.len(), 2);
        assert_eq!(result.rows[0].lcsc, "C25804");
        assert_eq!(result.rows[1].lcsc, "C25805");
        assert!(db.categories().unwrap().iter().any(|c| c.count == 4));
    }

    #[test]
    fn corrupt_and_wrong_schema_files_are_explicit_errors() {
        let dir = tempdir().unwrap();
        let bad = dir.path().join("corrupt.db");
        std::fs::write(&bad, b"this is not sqlite").unwrap();
        let error = CatalogDb::open_read_only(&bad).unwrap_err();
        assert!(
            matches!(
                error,
                CatalogError::InvalidDatabase(_) | CatalogError::Sqlite(_)
            ),
            "{error}"
        );

        let wrong = dir.path().join("wrong.db");
        let conn = Connection::open(&wrong).unwrap();
        conn.execute_batch("CREATE TABLE parts (x); CREATE TABLE mapping(x); CREATE TABLE meta(x); CREATE TABLE categories(x);").unwrap();
        drop(conn);
        let error = CatalogDb::open_read_only(&wrong).unwrap_err();
        assert!(matches!(error, CatalogError::InvalidDatabase(_)), "{error}");

        let error = CatalogDb::open_read_only(dir.path().join("missing.db")).unwrap_err();
        assert!(matches!(error, CatalogError::InvalidDatabase(_)), "{error}");
    }
}
