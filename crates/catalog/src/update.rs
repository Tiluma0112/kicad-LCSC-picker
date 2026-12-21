use std::fs::{self, File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Utc;
use reqwest::header::{HeaderMap, RANGE};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};

use crate::db::CatalogMeta;
use crate::error::CatalogError;
use crate::snapshot::{
    parse_sentinel, snapshot_url, ChunkIdentity, LibraryOption, SnapshotLayout, UPSTREAM_BASE,
};

const USER_AGENT_VALUE: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogValidation {
    pub sha256: String,
    pub size: u64,
    pub row_count: u64,
    pub meta: Option<CatalogMeta>,
}

#[derive(Debug, Clone)]
pub struct CandidateReport {
    pub zip_path: PathBuf,
    pub database_path: PathBuf,
    pub validation: CatalogValidation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdatePlan {
    pub library_id: String,
    pub db_name: String,
    pub chunk_count: u32,
    pub requires_full_candidate: bool,
    pub reason: String,
}

/// Decide what a remote check can prove.
///
/// The upstream distribution publishes only chunk counts and static-file
/// response headers.  A same count (even with the same ETag) is not a content
/// manifest, so an update always stages a fresh, fully verified candidate.
pub fn plan_update(option: LibraryOption, remote_chunk_count: u32) -> UpdatePlan {
    UpdatePlan {
        library_id: option.id.to_owned(),
        db_name: option.db_name.to_owned(),
        chunk_count: remote_chunk_count,
        requires_full_candidate: true,
        reason: "上游没有内容哈希清单；分块数或响应头相同不能证明内容未变，需完整候选下载后校验并原子启用".to_owned(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadChunkState {
    pub index: u32,
    pub downloaded: u64,
    pub identity: ChunkIdentity,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadState {
    pub library_id: String,
    pub expected_chunks: u32,
    pub chunks: Vec<DownloadChunkState>,
}

impl DownloadState {
    pub fn new(library_id: &str, expected_chunks: u32) -> Self {
        Self {
            library_id: library_id.to_owned(),
            expected_chunks,
            chunks: Vec::new(),
        }
    }

    pub fn load(path: &Path) -> Result<Option<Self>, CatalogError> {
        if !path.is_file() {
            return Ok(None);
        }
        let raw = fs::read_to_string(path)?;
        serde_json::from_str(&raw)
            .map(Some)
            .map_err(|error| CatalogError::Update(format!("断点状态文件损坏：{error}")))
    }

    pub fn save(&self, path: &Path) -> Result<(), CatalogError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let temporary = path.with_extension("json.tmp");
        {
            let mut file = File::create(&temporary)?;
            let serialized = serde_json::to_string_pretty(self)
                .map_err(|error| CatalogError::Update(format!("断点状态序列化失败：{error}")))?;
            file.write_all(serialized.as_bytes())?;
            file.sync_all()?;
        }
        if path.exists() {
            fs::remove_file(path)?;
        }
        fs::rename(&temporary, path)?;
        Ok(())
    }

    pub fn record(&mut self, state: DownloadChunkState) {
        if let Some(existing) = self.chunks.iter_mut().find(|c| c.index == state.index) {
            *existing = state;
        } else {
            self.chunks.push(state);
            self.chunks.sort_by_key(|c| c.index);
        }
    }
}

#[derive(Debug, Clone)]
pub struct ChunkProbe {
    pub remote: ChunkIdentity,
}

/// Blocking HTTP source used by the real download path.  Unit tests exercise
/// the pure state/assembly/install functions without touching the network.
pub struct HttpUpdateSource {
    client: reqwest::blocking::Client,
    base: String,
}

impl HttpUpdateSource {
    pub fn production() -> Result<Self, CatalogError> {
        Self::with_base(UPSTREAM_BASE)
    }

    pub fn with_base(base: &str) -> Result<Self, CatalogError> {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(45))
            .connect_timeout(Duration::from_secs(15))
            .user_agent(USER_AGENT_VALUE)
            .build()
            .map_err(CatalogError::Http)?;
        Ok(Self {
            client,
            base: base.to_owned(),
        })
    }

    pub fn sentinel(&self, option: LibraryOption) -> Result<SnapshotLayout, CatalogError> {
        let url = format!("{}/{}", self.base.trim_end_matches('/'), option.sentinel);
        let response = self.client.get(&url).send().map_err(CatalogError::Http)?;
        if !response.status().is_success() {
            return Err(CatalogError::Update(format!(
                "读取分块哨兵失败：HTTP {}",
                response.status()
            )));
        }
        let bytes = response.bytes().map_err(CatalogError::Http)?;
        if bytes.len() > 4096 {
            return Err(CatalogError::Update("分块哨兵响应异常大".to_owned()));
        }
        let raw = std::str::from_utf8(&bytes)
            .map_err(|_| CatalogError::Update("分块哨兵不是 UTF-8 文本".to_owned()))?;
        let expected_chunks = parse_sentinel(raw)?;
        Ok(SnapshotLayout {
            library: option,
            expected_chunks,
        })
    }

    pub fn probe(&self, url: &str) -> Result<ChunkProbe, CatalogError> {
        let response = self.client.head(url).send().map_err(CatalogError::Http)?;
        if !response.status().is_success() {
            return Err(CatalogError::Update(format!(
                "分块 HEAD 失败：HTTP {}",
                response.status()
            )));
        }
        let declared_length = response
            .headers()
            .get("content-length")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse::<u64>().ok());
        Ok(ChunkProbe {
            remote: identity_from_headers(response.headers(), declared_length),
        })
    }

    /// Download or resume one chunk.  Existing bytes are reused only when the
    /// state file has the same ETag, Last-Modified and total length as HEAD.
    pub fn download_chunk(
        &self,
        url: &str,
        destination: &Path,
        index: u32,
        state_path: &Path,
        library_id: &str,
        expected_chunks: u32,
    ) -> Result<DownloadChunkState, CatalogError> {
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        let probe = self.probe(url)?;
        let total = probe.remote.length.ok_or_else(|| {
            CatalogError::Update("远端未提供 Content-Length，无法安全续传".to_owned())
        })?;
        let mut state = DownloadState::load(state_path)?
            .unwrap_or_else(|| DownloadState::new(library_id, expected_chunks));
        if state.library_id != library_id || state.expected_chunks != expected_chunks {
            state = DownloadState::new(library_id, expected_chunks);
        }
        let prior = state.chunks.iter().find(|c| c.index == index).cloned();
        let mut existing = destination.metadata().map(|m| m.len()).unwrap_or(0);
        let can_resume = prior.as_ref().is_some_and(|prior| {
            existing > 0
                && existing < total
                && prior.downloaded == existing
                && prior.identity.compatible_for_resume(&probe.remote)
        });
        if !can_resume {
            if destination.exists() {
                fs::remove_file(destination)?;
            }
            existing = 0;
        }
        let mut request = self.client.get(url);
        if existing > 0 {
            request = request.header(RANGE, format!("bytes={existing}-"));
            if let Some(etag) = &probe.remote.etag {
                request = request.header("If-Range", etag.as_str());
            } else if let Some(last_modified) = &probe.remote.last_modified {
                request = request.header("If-Range", last_modified.as_str());
            }
        }
        let response = request.send().map_err(CatalogError::Http)?;
        let status = response.status();
        if !(status.is_success() || status == StatusCode::PARTIAL_CONTENT) {
            return Err(CatalogError::Update(format!("分块下载失败：HTTP {status}")));
        }
        let append = existing > 0 && status == StatusCode::PARTIAL_CONTENT;
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(!append)
            .open(destination)?;
        if append {
            file.seek(SeekFrom::Start(existing))?;
        }
        let mut response = response;
        let written = std::io::copy(&mut response, &mut file)?;
        file.sync_all()?;
        let final_len = if append { existing + written } else { written };
        if final_len != total {
            return Err(CatalogError::Update(format!(
                "分块 {index} 长度不符：收到 {final_len}，应为 {total}"
            )));
        }
        let entry = DownloadChunkState {
            index,
            downloaded: final_len,
            identity: probe.remote,
        };
        state.record(entry.clone());
        state.save(state_path)?;
        Ok(entry)
    }

    /// Download every chunk in order, reusing only a resumable in-progress
    /// candidate guarded by matching response identity.
    pub fn download_layout(
        &self,
        layout: &SnapshotLayout,
        staging_dir: &Path,
        progress: &mut dyn FnMut(u32, u32, &Path),
    ) -> Result<Vec<PathBuf>, CatalogError> {
        fs::create_dir_all(staging_dir)?;
        let state_path = staging_dir.join("download-state.json");
        let chunks_dir = staging_dir.join("chunks");
        fs::create_dir_all(&chunks_dir)?;
        let mut paths = Vec::new();
        for index in 1..=layout.expected_chunks {
            let destination = chunks_dir.join(format!("{index:03}.part"));
            let url = snapshot_url(layout.library.db_name, &self.base, index);
            self.download_chunk(
                &url,
                &destination,
                index,
                &state_path,
                layout.library.id,
                layout.expected_chunks,
            )?;
            progress(index, layout.expected_chunks, &destination);
            paths.push(destination);
        }
        Ok(paths)
    }
}

fn identity_from_headers(headers: &HeaderMap, content_length: Option<u64>) -> ChunkIdentity {
    ChunkIdentity {
        etag: header_string(headers, "etag"),
        last_modified: header_string(headers, "last-modified"),
        length: content_length,
    }
}

fn header_string(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(ToOwned::to_owned)
}

/// Atomically enable a verified candidate, retaining the previous database
/// as a timestamped backup until the new file is in place.
pub fn install_candidate(
    candidate_db: &Path,
    final_db: &Path,
    backup_dir: &Path,
) -> Result<Option<PathBuf>, CatalogError> {
    let validation = crate::snapshot::validate_catalog_file(candidate_db)?;
    if validation.size == 0 {
        return Err(CatalogError::Update("候选数据库为空".to_owned()));
    }
    if let Some(parent) = final_db.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::create_dir_all(backup_dir)?;
    let mut backup = None;
    if final_db.exists() {
        let stamp = Utc::now().format("%Y%m%dT%H%M%S%3fZ");
        let backup_path = backup_dir.join(format!(
            "{}.{}.bak",
            final_db
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("catalog"),
            stamp
        ));
        fs::copy(final_db, &backup_path)?;
        OpenOptions::new()
            .write(true)
            .open(&backup_path)?
            .sync_all()?;
        backup = Some(backup_path);
    }
    // Copy next to the destination so the final rename is same-volume.
    let staged = final_db.with_extension("db.installing");
    fs::copy(candidate_db, &staged)?;
    OpenOptions::new().write(true).open(&staged)?.sync_all()?;
    if final_db.exists() {
        fs::remove_file(final_db)?;
    }
    if let Err(error) = fs::rename(&staged, final_db) {
        if let Some(path) = &backup {
            let _ = fs::copy(path, final_db);
        }
        let _ = fs::remove_file(&staged);
        return Err(CatalogError::Update(format!(
            "启用候选数据库失败，已保留/回滚旧库：{error}"
        )));
    }
    Ok(backup)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{initialize_empty_catalog, write_meta, CatalogMeta};
    use crate::snapshot::library_option;

    #[test]
    fn plan_never_treats_same_count_as_current() {
        let option = library_option("current-parts").unwrap();
        let plan = plan_update(option, 3);
        assert!(plan.requires_full_candidate);
        assert_eq!(plan.chunk_count, 3);
        assert!(plan.reason.contains("需完整候选"));
    }

    #[test]
    fn install_keeps_previous_database_and_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let candidate = dir.path().join("candidate.db");
        initialize_empty_catalog(&candidate).unwrap();
        write_meta(
            &candidate,
            &CatalogMeta {
                filename: "candidate.db".into(),
                size: 10,
                partcount: 0,
                date: "2026-12-18".into(),
                last_update: "x".into(),
            },
        )
        .unwrap();
        let final_db = dir.path().join("data/catalog.db");
        fs::create_dir_all(final_db.parent().unwrap()).unwrap();
        fs::write(&final_db, b"old invalid db").unwrap();
        let backup_dir = dir.path().join("backups");
        let backup = install_candidate(&candidate, &final_db, &backup_dir)
            .unwrap()
            .unwrap();
        assert_eq!(fs::read(&backup).unwrap(), b"old invalid db");
        assert!(crate::CatalogDb::open_read_only(&final_db).is_ok());
        // Installing again creates a second backup, final remains valid.
        let backup2 = install_candidate(&candidate, &final_db, &backup_dir)
            .unwrap()
            .unwrap();
        assert!(backup2.is_file());
        assert!(crate::CatalogDb::open_read_only(&final_db).is_ok());
    }

    #[test]
    fn state_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let mut state = DownloadState::new("current-parts", 3);
        state.record(DownloadChunkState {
            index: 2,
            downloaded: 100,
            identity: ChunkIdentity {
                etag: Some("\"x\"".into()),
                last_modified: None,
                length: Some(200),
            },
        });
        state.record(DownloadChunkState {
            index: 1,
            downloaded: 200,
            identity: ChunkIdentity {
                etag: Some("\"y\"".into()),
                last_modified: None,
                length: Some(200),
            },
        });
        state.save(&path).unwrap();
        let loaded = DownloadState::load(&path).unwrap().unwrap();
        assert_eq!(
            loaded.chunks.iter().map(|c| c.index).collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert_eq!(loaded.chunks[0].downloaded, 200);
        fs::write(&path, b"{broken").unwrap();
        assert!(matches!(
            DownloadState::load(&path).unwrap_err(),
            CatalogError::Update(_)
        ));
    }

    #[test]
    fn invalid_candidate_is_not_installed() {
        let dir = tempfile::tempdir().unwrap();
        let candidate = dir.path().join("bad.db");
        fs::write(&candidate, b"not sqlite").unwrap();
        let final_db = dir.path().join("catalog.db");
        fs::write(&final_db, b"keep me").unwrap();
        assert!(install_candidate(&candidate, &final_db, &dir.path().join("backup")).is_err());
        assert_eq!(fs::read(&final_db).unwrap(), b"keep me");
    }

    #[test]
    fn validation_reports_real_counts_and_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("empty.db");
        initialize_empty_catalog(&db).unwrap();
        let report = crate::snapshot::validate_catalog_file(&db).unwrap();
        assert_eq!(report.row_count, 0);
        assert_eq!(report.sha256.len(), 64);
        assert!(report.size > 0);
    }
}
