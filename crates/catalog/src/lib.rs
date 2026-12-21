//! Local SQLite FTS5 catalog plus safe snapshot download/install.

pub mod cache;
pub mod db;
pub mod error;
pub mod snapshot;
pub mod update;

pub use cache::{CacheDb, CachedMapping};
pub use db::{
    initialize_empty_catalog, insert_catalog_row, write_meta, CatalogDb, CatalogMeta,
    CategoryCount, SearchQuery, SearchResult, SortBy,
};
pub use error::CatalogError;
pub use snapshot::{
    assemble_and_validate, catalog_filename, library_option, snapshot_url, validate_catalog_file,
    ChunkIdentity, SnapshotLayout, LIBRARY_OPTIONS,
};
pub use update::{
    install_candidate, plan_update, CandidateReport, ChunkProbe, DownloadChunkState, DownloadState,
    HttpUpdateSource, UpdatePlan,
};
