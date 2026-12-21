//! Disposable cache, scoped to one immutable SQLite snapshot. No source writes.
use super::*;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

#[derive(Serialize, Deserialize, Eq, PartialEq)]
struct Stamp {
    path: PathBuf,
    size: u64,
    modified: u128,
    sqlite_header: u32,
    little_endian: bool,
}

impl Stamp {
    fn read(path: &Path) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let info = file.metadata()?;
        let mut header = [0; 100];
        file.read_exact(&mut header)?;
        Ok(Self {
            path: path.canonicalize()?,
            size: info.len(),
            modified: info
                .modified()?
                .duration_since(UNIX_EPOCH)
                .map_err(io::Error::other)?
                .as_nanos(),
            sqlite_header: crc32fast::hash(&header),
            little_endian: cfg!(target_endian = "little"),
        })
    }
}

#[derive(Serialize, Deserialize)]
struct Header {
    stamp: Stamp,
    groups: Vec<CategoryCount>,
    packages: Dictionary,
    brands: Dictionary,
    prefixes: Option<Dictionary>,
    text_crc: u32,
}

fn invalid() -> io::Error {
    io::Error::other("无效或过期的目录索引")
}

fn write_block(out: &mut File, data: &[u8]) -> io::Result<()> {
    out.write_all(&(data.len() as u64).to_le_bytes())?;
    out.write_all(&crc32fast::hash(data).to_le_bytes())?;
    out.write_all(data)
}

fn read_block<T: bytemuck::Pod>(file: &mut File, limit: usize) -> io::Result<Vec<T>> {
    let mut len = [0; 8];
    let mut crc = [0; 4];
    file.read_exact(&mut len)?;
    file.read_exact(&mut crc)?;
    let n = usize::try_from(u64::from_le_bytes(len)).map_err(|_| invalid())?;
    let width = std::mem::size_of::<T>();
    if n % width != 0 || n / width > limit || n as u64 > file.metadata()?.len() {
        return Err(invalid());
    }
    let mut data = vec![T::zeroed(); n / width];
    let bytes = bytemuck::cast_slice_mut(&mut data);
    file.read_exact(bytes)?;
    if crc32fast::hash(bytes) != u32::from_le_bytes(crc) {
        return Err(invalid());
    }
    Ok(data)
}

impl BrowseIndex {
    fn save(&mut self, path: &Path, stamp: Stamp) -> io::Result<()> {
        let dir = path.parent().ok_or_else(invalid)?;
        std::fs::create_dir_all(dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        let file = tmp.as_file_mut();
        let crc = self.short.as_ref().map_or(0, |s| crc32fast::hash(&s.bytes));
        let header = Header {
            stamp,
            groups: self.groups.clone(),
            packages: self.packages.clone(),
            brands: self.brands.clone(),
            prefixes: self.short.as_ref().map(|s| s.prefixes.clone()),
            text_crc: crc,
        };
        write_block(file, &serde_json::to_vec(&header)?)?;
        write_block(file, bytemuck::cast_slice(&self.rows))?;
        write_block(file, &self.codes)?;
        let mut start = 0;
        if let Some(s) = &self.short {
            write_block(file, bytemuck::cast_slice(&s.ends))?;
            start = file.stream_position()?;
            file.write_all(&s.bytes)?;
        }
        file.flush()?;
        let file = tmp.persist(path).map_err(|e| e.error)?;
        if let Some(s) = &mut self.short {
            s.file = Some((file, start, crc));
            s.bytes = Vec::new();
        }
        Ok(())
    }

    fn load(path: &Path, stamp: &Stamp) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let h: Header = serde_json::from_slice(&read_block::<u8>(&mut file, 16 << 20)?)?;
        if &h.stamp != stamp {
            return Err(invalid());
        }
        let rows = read_block::<Entry>(&mut file, 3_000_000)?;
        let codes = read_block::<u8>(&mut file, 64 << 20)?;
        let valid = |dict: &Dictionary| dict.0.values().all(|&i| (i as usize) < dict.0.len());
        if !valid(&h.packages)
            || !valid(&h.brands)
            || rows.iter().any(|r| {
                r.group as usize >= h.groups.len()
                    || r.brand as usize >= h.brands.0.len()
                    || r.package as usize >= h.packages.0.len()
                    || r.stock_order as usize >= rows.len()
                    || r.code_start > r.code_end
                    || r.code_end as usize > codes.len()
                    || !r.price.is_finite()
            })
        {
            return Err(invalid());
        }
        let short = if let Some(prefixes) = h.prefixes {
            let ends = read_block::<[u32; 2]>(&mut file, rows.len())?;
            let start = file.stream_position()?;
            let len = ends.last().map_or(0, |last| last[0] as usize);
            if !valid(&prefixes)
                || ends.len() != rows.len()
                || len > ShortText::LIMIT
                || file.metadata()?.len() != start + len as u64
                || ends.windows(2).any(|p| p[0][0] > p[1][0])
                || ends.iter().any(|e| e[1] as usize >= prefixes.0.len())
            {
                return Err(invalid());
            }
            Some(ShortText {
                bytes: Vec::new(),
                ends,
                prefixes,
                file: Some((file, start, h.text_crc)),
            })
        } else {
            None
        };
        let mut index = Self {
            rows,
            codes,
            groups: h.groups,
            packages: h.packages,
            brands: h.brands,
            short,
            ..Default::default()
        };
        index.build_categories();
        Ok(index)
    }
}

impl CatalogDb {
    /// Use a private picker cache directory. The boolean reports a cache hit.
    /// Failure to read or persist the cache never blocks the live catalog.
    pub fn prepare_cached_browse_index(
        &mut self,
        dir: &Path,
    ) -> Result<(Vec<CategoryCount>, bool), CatalogError> {
        // Bump the filename for layout or parser semantics changes.
        let path = dir.join("browse-v1.bin");
        let stamp = Stamp::read(&self.path).ok();
        if let Some(index) = stamp
            .as_ref()
            .and_then(|s| BrowseIndex::load(&path, s).ok())
        {
            let mut groups = index.groups.clone();
            groups.sort_by(|a, b| (&a.first, &a.second).cmp(&(&b.first, &b.second)));
            self.browse = Some(index);
            return Ok((groups, true));
        }
        let groups = self.prepare_browse_index()?;
        if let (Some(index), Some(stamp)) = (&mut self.browse, stamp) {
            if Stamp::read(&self.path).ok().as_ref() == Some(&stamp) {
                let _ = index.save(&path, stamp);
            }
        }
        Ok((groups, false))
    }
}
