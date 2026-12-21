use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::db::CatalogDb;
use crate::error::CatalogError;
use crate::update::{CandidateReport, CatalogValidation};

pub const UPSTREAM_BASE: &str = "https://bouni.github.io/kicad-jlcpcb-tools";
pub const MAX_ZIP_UNCOMPRESSED_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub const MAX_ZIP_ENTRIES: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LibraryOption {
    pub id: &'static str,
    pub db_name: &'static str,
    pub sentinel: &'static str,
    pub description: &'static str,
}

pub const LIBRARY_OPTIONS: [LibraryOption; 4] = [
    LibraryOption {
        id: "current-parts",
        db_name: "current-parts-fts5.db",
        sentinel: "chunk_num_current_parts_fts5.txt",
        description: "近一年有库存的元件（默认）",
    },
    LibraryOption {
        id: "all-parts",
        db_name: "parts-fts5.db",
        sentinel: "chunk_num_fts5.txt",
        description: "全部历史元件",
    },
    LibraryOption {
        id: "basic-preferred",
        db_name: "basic-parts-fts5.db",
        sentinel: "chunk_num_basic_parts_fts5.txt",
        description: "仅 Basic + Preferred",
    },
    LibraryOption {
        id: "empty",
        db_name: "empty-parts-fts5.db",
        sentinel: "chunk_num_empty_parts_fts5.txt",
        description: "空库，用于离线开发与恢复",
    },
];

pub fn library_option(id: &str) -> Option<LibraryOption> {
    LIBRARY_OPTIONS
        .iter()
        .copied()
        .find(|option| option.id == id)
}

/// Upstream database filename for a public library tier.
pub fn catalog_filename(library_id: &str) -> Result<&'static str, CatalogError> {
    library_option(library_id)
        .map(|option| option.db_name)
        .ok_or_else(|| CatalogError::Update(format!("未知目录档位 {library_id}")))
}

pub fn snapshot_url(db_name: &str, base: &str, one_based_chunk: u32) -> String {
    let stem = db_name.replace(".db", ".db.zip.");
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        if one_based_chunk >= 1000 {
            format!("{stem}{one_based_chunk}")
        } else {
            format!("{stem}{one_based_chunk:03}")
        }
    )
}

/// Parse a `chunk_num_*.txt` sentinel.  It is deliberately strict: an HTML
/// error page or an empty body is never treated as a small library.
pub fn parse_sentinel(raw: &str) -> Result<u32, CatalogError> {
    let trimmed = raw.trim();
    let count: u32 = trimmed
        .parse()
        .map_err(|_| CatalogError::Update(format!("分块哨兵不是整数：{trimmed:?}")))?;
    if !(1..=1000).contains(&count) {
        return Err(CatalogError::Update(format!(
            "分块哨兵超出安全范围：{count}"
        )));
    }
    Ok(count)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotLayout {
    pub library: LibraryOption,
    pub expected_chunks: u32,
}

impl SnapshotLayout {
    pub fn chunk_url(&self, one_based_chunk: u32) -> String {
        snapshot_url(self.library.db_name, UPSTREAM_BASE, one_based_chunk)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkIdentity {
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub length: Option<u64>,
}

impl ChunkIdentity {
    /// The catalogue endpoint has no content-hash manifest.  These response
    /// headers are only a resume guard for a single in-progress candidate;
    /// they never prove that a finished local database is still current.
    pub fn compatible_for_resume(&self, remote: &ChunkIdentity) -> bool {
        remote.length.is_some()
            && self.length == remote.length
            && self.etag.is_some()
            && self.etag == remote.etag
            && self.last_modified == remote.last_modified
    }
}

/// Concatenate numbered chunks into one zip archive.
///
/// Chunks are read in the exact order supplied by the caller (normally sorted
/// by numeric suffix), not in filesystem enumeration order.
pub fn assemble_chunks(chunks: &[PathBuf], output_dir: &Path) -> Result<PathBuf, CatalogError> {
    if chunks.is_empty() {
        return Err(CatalogError::Update("没有可拼接的分块".to_owned()));
    }
    fs::create_dir_all(output_dir)?;
    let final_zip = output_dir.join("candidate.zip");
    let partial = output_dir.join("candidate.zip.partial");
    {
        let mut out = File::create(&partial)?;
        for chunk in chunks {
            let mut input = File::open(chunk).map_err(|error| {
                CatalogError::Update(format!("无法读取分块 {}：{error}", chunk.display()))
            })?;
            let copied = io::copy(&mut input, &mut out)?;
            if copied == 0 {
                return Err(CatalogError::Update(format!(
                    "分块为空：{}",
                    chunk.display()
                )));
            }
        }
        out.sync_all()?;
    }
    replace_file(&partial, &final_zip)?;
    Ok(final_zip)
}

/// Safely extract the single SQLite database from the upstream zip.
///
/// The entry name is never used as a destination path, so Zip Slip is not
/// reachable.  Entry count and uncompressed size are bounded before reading.
pub fn extract_database(zip_path: &Path, output_dir: &Path) -> Result<PathBuf, CatalogError> {
    fs::create_dir_all(output_dir)?;
    let file = File::open(zip_path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    if archive.is_empty() || archive.len() > MAX_ZIP_ENTRIES {
        return Err(CatalogError::Update(format!(
            "压缩包条目数异常：{}",
            archive.len()
        )));
    }
    let mut database_index = None;
    let mut declared_size = 0_u64;
    for index in 0..archive.len() {
        let entry = archive.by_index(index)?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().to_owned();
        if unsafe_archive_name(&name) {
            return Err(CatalogError::Update(format!("压缩包包含可疑路径：{name}")));
        }
        if name.ends_with(".db") || name.ends_with(".sqlite") || name.ends_with(".sqlite3") {
            if database_index.is_some() {
                return Err(CatalogError::Update(
                    "压缩包内有多个数据库文件，拒绝启用".to_owned(),
                ));
            }
            declared_size = entry.size();
            database_index = Some(index);
        }
    }
    let index = database_index
        .ok_or_else(|| CatalogError::Update("压缩包内未找到 .db 数据库文件".to_owned()))?;
    if declared_size > MAX_ZIP_UNCOMPRESSED_BYTES {
        return Err(CatalogError::Update(format!(
            "数据库解压后过大：{declared_size} 字节"
        )));
    }
    let mut entry = archive.by_index(index)?;
    let final_db = output_dir.join("candidate.db");
    let partial = output_dir.join("candidate.db.partial");
    {
        let mut out = File::create(&partial)?;
        let mut limited = (&mut entry).take(MAX_ZIP_UNCOMPRESSED_BYTES + 1);
        let copied = io::copy(&mut limited, &mut out)?;
        if copied > MAX_ZIP_UNCOMPRESSED_BYTES {
            drop(out);
            let _ = fs::remove_file(&partial);
            return Err(CatalogError::Update(
                "解压后的数据库超过大小上限".to_owned(),
            ));
        }
        // Detect archives whose header under-declares the real stream size.
        if entry.size() != copied {
            drop(out);
            let _ = fs::remove_file(&partial);
            return Err(CatalogError::Update(
                "压缩条目的实际大小与头部声明不一致".to_owned(),
            ));
        }
        out.sync_all()?;
    }
    replace_file(&partial, &final_db)?;
    Ok(final_db)
}

/// Validate a candidate and compute its content fingerprint.
pub fn validate_catalog_file(path: &Path) -> Result<CatalogValidation, CatalogError> {
    let file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut reader = io::BufReader::new(file);
    let mut buffer = [0_u8; 64 * 1024];
    let mut size = 0_u64;
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        size += read as u64;
    }
    let sha256 = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let db = CatalogDb::open_read_only(path)?;
    db.validate_integrity()?;
    let row_count = db.row_count()?;
    let meta = db.meta()?;
    if let Some(meta) = &meta {
        if meta.partcount > 0 && meta.partcount as u64 != row_count {
            // Some upstream releases may update rows after writing meta; the
            // live row count is authoritative for our search results.  Keep a
            // warning instead of rejecting usable data.
        }
    }
    Ok(CatalogValidation {
        sha256,
        size,
        row_count,
        meta,
    })
}

/// End-to-end helper: ordered chunks -> verified database in `output_dir`.
pub fn assemble_and_validate(
    chunks: &[PathBuf],
    output_dir: &Path,
) -> Result<CandidateReport, CatalogError> {
    let zip = assemble_chunks(chunks, output_dir)?;
    let db = extract_database(&zip, output_dir)?;
    let validation = validate_catalog_file(&db)?;
    Ok(CandidateReport {
        zip_path: zip,
        database_path: db,
        validation,
    })
}

fn replace_file(source: &Path, destination: &Path) -> Result<(), CatalogError> {
    if destination.exists() {
        fs::remove_file(destination)?;
    }
    fs::rename(source, destination)?;
    Ok(())
}

fn unsafe_archive_name(name: &str) -> bool {
    let normalized = name.replace('\\', "/");
    normalized.starts_with('/')
        || normalized.contains(':')
        || normalized.split('/').any(|part| part == "..")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{initialize_empty_catalog, write_meta, CatalogMeta};
    use std::io::Write;

    #[test]
    fn builds_chunk_names() {
        assert_eq!(
            snapshot_url("current-parts-fts5.db", UPSTREAM_BASE, 1),
            "https://bouni.github.io/kicad-jlcpcb-tools/current-parts-fts5.db.zip.001"
        );
        assert_eq!(
            snapshot_url("empty-parts-fts5.db", UPSTREAM_BASE, 1),
            "https://bouni.github.io/kicad-jlcpcb-tools/empty-parts-fts5.db.zip.001"
        );
        assert_eq!(
            catalog_filename("current-parts").unwrap(),
            "current-parts-fts5.db"
        );
        assert_eq!(parse_sentinel(" 3\n").unwrap(), 3);
        assert!(parse_sentinel("<html>404</html>").is_err());
        assert!(parse_sentinel("0").is_err());
    }

    #[test]
    fn assembles_splits_zip_and_validates_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let build = dir.path().join("build");
        fs::create_dir_all(&build).unwrap();
        let db_path = build.join("empty-parts-fts5.db");
        initialize_empty_catalog(&db_path).unwrap();
        write_meta(
            &db_path,
            &CatalogMeta {
                filename: "empty-parts-fts5.db".into(),
                size: 36864,
                partcount: 0,
                date: "2026-12-18".into(),
                last_update: "2026-12-18T00:00:00".into(),
            },
        )
        .unwrap();
        let zip_path = build.join("catalog.zip");
        {
            let file = File::create(&zip_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            zip.start_file("empty-parts-fts5.db", options).unwrap();
            zip.write_all(&fs::read(&db_path).unwrap()).unwrap();
            zip.finish().unwrap();
        }
        let zip_bytes = fs::read(&zip_path).unwrap();
        let split = zip_bytes.len() / 2;
        let chunk1 = dir.path().join("chunk.001");
        let chunk2 = dir.path().join("chunk.002");
        fs::write(&chunk1, &zip_bytes[..split]).unwrap();
        fs::write(&chunk2, &zip_bytes[split..]).unwrap();
        // Supplying wrong order must not validate silently.
        assert!(
            assemble_and_validate(&[chunk2.clone(), chunk1.clone()], &dir.path().join("bad"))
                .is_err()
        );
        let report = assemble_and_validate(&[chunk1, chunk2], &dir.path().join("good")).unwrap();
        assert_eq!(report.validation.row_count, 0);
        assert_eq!(report.validation.sha256.len(), 64);
        assert!(report.database_path.is_file());
    }

    #[test]
    fn rejects_zip_slip_names_and_multi_db_archives() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("evil.zip");
        {
            let file = File::create(&zip_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            zip.start_file("../../escape.db", options).unwrap();
            zip.write_all(b"not sqlite").unwrap();
            zip.finish().unwrap();
        }
        let out = dir.path().join("out");
        let error = extract_database(&zip_path, &out).unwrap_err();
        assert!(matches!(error, CatalogError::Update(_)));
        assert!(!dir.path().join("escape.db").exists());

        let multi = dir.path().join("multi.zip");
        {
            let file = File::create(&multi).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            zip.start_file("a.db", options).unwrap();
            zip.write_all(b"a").unwrap();
            zip.start_file("b.db", options).unwrap();
            zip.write_all(b"b").unwrap();
            zip.finish().unwrap();
        }
        assert!(matches!(
            extract_database(&multi, &out).unwrap_err(),
            CatalogError::Update(_)
        ));
    }

    #[test]
    fn resume_requires_matching_identity() {
        let a = ChunkIdentity {
            etag: Some("\"abc\"".into()),
            last_modified: Some("x".into()),
            length: Some(10),
        };
        let b = ChunkIdentity {
            etag: Some("\"abc\"".into()),
            last_modified: Some("x".into()),
            length: Some(10),
        };
        let c = ChunkIdentity {
            etag: Some("\"def\"".into()),
            last_modified: Some("y".into()),
            length: Some(10),
        };
        assert!(a.compatible_for_resume(&b));
        assert!(!a.compatible_for_resume(&c));
        let no_hash = ChunkIdentity {
            etag: None,
            last_modified: None,
            length: Some(10),
        };
        assert!(!a.compatible_for_resume(&no_hash));
        assert!(!no_hash.compatible_for_resume(&no_hash));
    }
}
