use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, Utc};
use lcsc_domain::{
    normalize_lcsc, AssetKind, ComponentDetail, DataOrigin, DetailEnvelope, EasyEdaDocument,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::CatalogError;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedMapping {
    pub lcsc: String,
    pub asset_kind: AssetKind,
    pub library: String,
    pub asset_name: String,
    pub created_at: DateTime<Utc>,
}

/// SQLite cache for live details, EasyEDA documents, and user bindings.
///
/// The cache is intentionally separate from the read-only upstream catalog;
/// catalogs can be replaced atomically without touching user preferences.
#[derive(Debug)]
pub struct CacheDb {
    conn: Connection,
    path: PathBuf,
}

impl CacheDb {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, CatalogError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(3))?;
        conn.execute_batch(
            r#"
            PRAGMA journal_mode=WAL;
            PRAGMA foreign_keys=ON;
            CREATE TABLE IF NOT EXISTS details (
                lcsc TEXT PRIMARY KEY,
                payload TEXT NOT NULL,
                fetched_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS easyeda_docs (
                uuid TEXT PRIMARY KEY,
                payload TEXT NOT NULL,
                fetched_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS mappings (
                lcsc TEXT NOT NULL,
                asset_kind TEXT NOT NULL,
                library TEXT NOT NULL,
                asset_name TEXT NOT NULL,
                created_at TEXT NOT NULL,
                PRIMARY KEY (lcsc, asset_kind)
            );
            "#,
        )?;
        Ok(Self {
            conn,
            path: path.to_owned(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn put_detail(
        &self,
        detail: &ComponentDetail,
        fetched_at: DateTime<Utc>,
    ) -> Result<(), CatalogError> {
        let payload = serde_json::to_string(detail).map_err(|error| {
            CatalogError::InvalidDatabase(format!("详情缓存序列化失败：{error}"))
        })?;
        self.conn.execute(
            "INSERT INTO details(lcsc,payload,fetched_at) VALUES(?1,?2,?3)
             ON CONFLICT(lcsc) DO UPDATE SET payload=excluded.payload,fetched_at=excluded.fetched_at",
            params![detail.lcsc, payload, fetched_at.to_rfc3339()],
        )?;
        Ok(())
    }

    /// Read a detail from cache.  Expired entries are returned only when the
    /// caller explicitly allows stale data (offline mode); their origin is
    /// marked `Cache`/`Offline` so the UI never presents them as live.
    pub fn get_detail(
        &self,
        raw_lcsc: &str,
        ttl: Duration,
        now: DateTime<Utc>,
        allow_stale: bool,
        offline: bool,
    ) -> Result<Option<DetailEnvelope>, CatalogError> {
        let lcsc = normalize_lcsc(raw_lcsc)
            .map_err(|error| CatalogError::InvalidDatabase(error.to_string()))?;
        let row: Option<(String, String)> = self
            .conn
            .query_row(
                "SELECT payload,fetched_at FROM details WHERE lcsc=?1",
                params![lcsc],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((payload, fetched_raw)) = row else {
            return Ok(None);
        };
        let fetched_at = DateTime::parse_from_rfc3339(&fetched_raw)
            .map(|value| value.with_timezone(&Utc))
            .unwrap_or_else(|_| DateTime::<Utc>::from_timestamp(0, 0).unwrap_or_default());
        let fresh = now.signed_duration_since(fetched_at) <= ttl;
        if !fresh && !allow_stale {
            return Ok(None);
        }
        let detail: ComponentDetail = serde_json::from_str(&payload)
            .map_err(|error| CatalogError::InvalidDatabase(format!("详情缓存内容损坏：{error}")))?;
        Ok(Some(DetailEnvelope {
            detail,
            fetched_at,
            origin: if offline {
                DataOrigin::Offline
            } else {
                DataOrigin::Cache
            },
        }))
    }

    pub fn cache_document(
        &self,
        document: &EasyEdaDocument,
        fetched_at: DateTime<Utc>,
    ) -> Result<(), CatalogError> {
        let payload = serde_json::to_string(document).map_err(|error| {
            CatalogError::InvalidDatabase(format!("EasyEDA 文档序列化失败：{error}"))
        })?;
        self.conn.execute(
            "INSERT INTO easyeda_docs(uuid,payload,fetched_at) VALUES(?1,?2,?3)
             ON CONFLICT(uuid) DO UPDATE SET payload=excluded.payload,fetched_at=excluded.fetched_at",
            params![document.uuid, payload, fetched_at.to_rfc3339()],
        )?;
        Ok(())
    }

    pub fn get_document(&self, uuid: &str) -> Result<Option<EasyEdaDocument>, CatalogError> {
        let payload: Option<String> = self
            .conn
            .query_row(
                "SELECT payload FROM easyeda_docs WHERE uuid=?1",
                params![uuid],
                |row| row.get(0),
            )
            .optional()?;
        let Some(payload) = payload else {
            return Ok(None);
        };
        serde_json::from_str(&payload).map(Some).map_err(|error| {
            CatalogError::InvalidDatabase(format!("EasyEDA 文档缓存损坏：{error}"))
        })
    }

    pub fn save_mapping(
        &self,
        raw_lcsc: &str,
        kind: AssetKind,
        library: &str,
        asset_name: &str,
        now: DateTime<Utc>,
    ) -> Result<(), CatalogError> {
        let lcsc = normalize_lcsc(raw_lcsc)
            .map_err(|error| CatalogError::InvalidDatabase(error.to_string()))?;
        if library.trim().is_empty() || asset_name.trim().is_empty() {
            return Err(CatalogError::InvalidDatabase(
                "手动绑定必须提供库名与资产名".to_owned(),
            ));
        }
        self.conn.execute(
            "INSERT INTO mappings(lcsc,asset_kind,library,asset_name,created_at) VALUES(?1,?2,?3,?4,?5)
             ON CONFLICT(lcsc,asset_kind) DO UPDATE SET library=excluded.library,asset_name=excluded.asset_name,created_at=excluded.created_at",
            params![lcsc, kind.as_str(), library, asset_name, now.to_rfc3339()],
        )?;
        Ok(())
    }

    pub fn mapping(
        &self,
        raw_lcsc: &str,
        kind: AssetKind,
    ) -> Result<Option<CachedMapping>, CatalogError> {
        let lcsc = normalize_lcsc(raw_lcsc)
            .map_err(|error| CatalogError::InvalidDatabase(error.to_string()))?;
        let row = self
            .conn
            .query_row(
                "SELECT library,asset_name,created_at FROM mappings WHERE lcsc=?1 AND asset_kind=?2",
                params![lcsc, kind.as_str()],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?)),
            )
            .optional()?;
        Ok(row.map(|(library, asset_name, created)| CachedMapping {
            lcsc,
            asset_kind: kind,
            library,
            asset_name,
            created_at: DateTime::parse_from_rfc3339(&created)
                .map(|value| value.with_timezone(&Utc))
                .unwrap_or_else(|_| DateTime::<Utc>::from_timestamp(0, 0).unwrap_or_default()),
        }))
    }

    pub fn mappings(&self) -> Result<Vec<CachedMapping>, CatalogError> {
        let mut stmt = self.conn.prepare(
            "SELECT lcsc,asset_kind,library,asset_name,created_at FROM mappings ORDER BY lcsc,asset_kind",
        )?;
        let rows = stmt
            .query_map([], |row| {
                let kind: String = row.get(1)?;
                let created: String = row.get(4)?;
                Ok(CachedMapping {
                    lcsc: row.get(0)?,
                    asset_kind: match kind.as_str() {
                        "symbol" => AssetKind::Symbol,
                        "footprint" => AssetKind::Footprint,
                        _ => AssetKind::Model3d,
                    },
                    library: row.get(2)?,
                    asset_name: row.get(3)?,
                    created_at: DateTime::parse_from_rfc3339(&created)
                        .map(|value| value.with_timezone(&Utc))
                        .unwrap_or_else(|_| {
                            DateTime::<Utc>::from_timestamp(0, 0).unwrap_or_default()
                        }),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn delete_mapping(&self, raw_lcsc: &str, kind: AssetKind) -> Result<bool, CatalogError> {
        let lcsc = normalize_lcsc(raw_lcsc)
            .map_err(|error| CatalogError::InvalidDatabase(error.to_string()))?;
        Ok(self.conn.execute(
            "DELETE FROM mappings WHERE lcsc=?1 AND asset_kind=?2",
            params![lcsc, kind.as_str()],
        )? > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use lcsc_domain::LibraryType;

    fn detail(lcsc: &str) -> ComponentDetail {
        ComponentDetail {
            lcsc: lcsc.into(),
            brand: "UNI-ROYAL".into(),
            mpn: "0603WAF1002T5E".into(),
            name: "Resistor".into(),
            package: "0603".into(),
            description: "10k".into(),
            library_type: LibraryType::Basic,
            component_product_type: Some(0),
            assembly_process: Some("SMT".into()),
            stock: 100,
            least_number: Some(20),
            least_number_price: Some(0.006),
            designator: "R".into(),
            first_category: "Resistors".into(),
            second_category: "Chip".into(),
            attributes: vec![],
            prices: vec![],
            jlc_prices: vec![],
            datasheet_url: None,
            datasheet_file_access_id: None,
            lcsc_url: None,
            min_image: None,
            min_image_access_id: None,
            big_image_access_id: None,
        }
    }

    #[test]
    fn detail_cache_marks_stale_and_offline_sources() {
        let dir = tempfile::tempdir().unwrap();
        let cache = CacheDb::open(dir.path().join("cache.db")).unwrap();
        let t0 = Utc.with_ymd_and_hms(2026, 12, 18, 12, 0, 0).unwrap();
        let t1 = t0 + Duration::hours(25);
        cache.put_detail(&detail("C25804"), t0).unwrap();
        let fresh = cache
            .get_detail(
                "C25804",
                Duration::hours(24),
                t0 + Duration::hours(1),
                false,
                false,
            )
            .unwrap()
            .unwrap();
        assert_eq!(fresh.origin, DataOrigin::Cache);
        // Online refresh path refuses expired data.
        assert!(cache
            .get_detail("C25804", Duration::hours(24), t1, false, false)
            .unwrap()
            .is_none());
        // Offline path returns the stale entry and labels it clearly.
        let stale = cache
            .get_detail("C25804", Duration::hours(24), t1, true, true)
            .unwrap()
            .unwrap();
        assert_eq!(stale.origin, DataOrigin::Offline);
        assert_eq!(stale.fetched_at, t0);
        assert_eq!(stale.detail.mpn, "0603WAF1002T5E");
    }

    #[test]
    fn document_and_mapping_persist() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cache.db");
        let cache = CacheDb::open(&path).unwrap();
        let doc = EasyEdaDocument {
            uuid: "abc".into(),
            title: "r".into(),
            display_title: "R0603".into(),
            doc_type: 4,
            data_str: "x".into(),
            model_3d_uri: None,
            updated_at: None,
        };
        cache.cache_document(&doc, Utc::now()).unwrap();
        assert_eq!(cache.get_document("abc").unwrap().unwrap(), doc);
        let now = Utc::now();
        cache
            .save_mapping(
                "c25804",
                AssetKind::Footprint,
                "Resistor_SMD",
                "R_0603_1608Metric",
                now,
            )
            .unwrap();
        let mapping = cache
            .mapping("C25804", AssetKind::Footprint)
            .unwrap()
            .unwrap();
        assert_eq!(mapping.library, "Resistor_SMD");
        assert_eq!(cache.mappings().unwrap().len(), 1);
        cache
            .save_mapping(
                "C25804",
                AssetKind::Footprint,
                "Package_TO_SOT_SMD",
                "SOT-23-3",
                now,
            )
            .unwrap();
        assert_eq!(cache.mappings().unwrap().len(), 1);
        assert!(cache
            .delete_mapping("C25804", AssetKind::Footprint)
            .unwrap());
        assert!(!cache
            .delete_mapping("C25804", AssetKind::Footprint)
            .unwrap());
        drop(cache);
        let reopened = CacheDb::open(&path).unwrap();
        assert!(reopened.get_document("abc").unwrap().is_some());
    }
}
