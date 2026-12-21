//! Immutable, session-local lookup for a read-only catalog snapshot.
use super::{
    fts_expression, fts_tokens, is_lcsc_shape, CatalogDb, CatalogError, CategoryCount, SearchQuery,
    SortBy,
};
use lcsc_domain::{parse_catalog_prices, LibraryType};
use rusqlite::{Connection, Row};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{Read, Seek, SeekFrom};
use std::sync::Arc;
mod cache;
fn library_bit(lib: LibraryType) -> u32 {
    1u32 << (lib as u32)
}

#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
struct Dictionary(HashMap<String, u32>);

impl Dictionary {
    fn intern(&mut self, s: &str) -> u32 {
        if let Some(&id) = self.0.get(s) {
            return id;
        }
        let id = self.0.len() as u32;
        self.0.insert(s.to_owned(), id);
        id
    }

    fn matches(&self, accept: impl Fn(&str) -> bool) -> Vec<bool> {
        let mut mask = vec![false; self.0.len()];
        for (name, &id) in &self.0 {
            mask[id as usize] = accept(name);
        }
        mask
    }
}

#[derive(Debug, Copy, Clone, bytemuck::Zeroable, bytemuck::Pod)]
#[repr(C)]
struct Entry {
    id: i64,
    price: f64, // -1 is missing, matching the original Option ordering.
    stock: u32,
    code_start: u32,
    code_end: u32,
    group: u32,
    package: u32,
    brand: u32,
    library: u32,
    stock_order: u32,
}

#[derive(Debug, Default)]
pub(super) struct BrowseIndex {
    rows: Vec<Entry>,
    codes: Vec<u8>,
    groups: Vec<CategoryCount>,
    packages: Dictionary,
    brands: Dictionary,
    // Keep the frequent unfiltered category page independent of category size.
    categories: BTreeMap<String, Category>,
    short: Option<ShortText>,
    postings: RefCell<VecDeque<(String, Arc<[u32]>)>>,
}

#[derive(Debug, Default)]
struct Category {
    all: Vec<u32>,
    children: BTreeMap<String, Vec<u32>>,
}

pub(super) struct Page {
    pub ids: Vec<i64>,
    pub total: usize,
}

impl BrowseIndex {
    fn code(&self, row: &Entry) -> &[u8] {
        &self.codes[row.code_start as usize..row.code_end as usize]
    }

    fn slot(&self, id: i64) -> Option<u32> {
        let i = id.wrapping_sub(1) as usize;
        if self.rows.get(i).is_some_and(|row| row.id == id) {
            return Some(i as u32);
        }
        self.rows
            .binary_search_by_key(&id, |r| r.id)
            .ok()
            .map(|i| i as u32)
    }

    fn category(&self, q: &SearchQuery) -> Option<&[u32]> {
        let first = q.first_category.as_deref()?.trim();
        if first.is_empty() {
            return None;
        }
        let cat = self.categories.get(&first.to_ascii_lowercase())?;
        match q.second_category.as_deref().map(str::trim) {
            Some(second) if !second.is_empty() => {
                Some(cat.children.get(&second.to_ascii_lowercase())?)
            }
            _ => Some(&cat.all),
        }
    }

    // A posting list contains only row slots. Stock, price and facets never
    // affect the keyword cache, so switching sorts or pages reuses the hit set.
    fn hits(
        &self,
        conn: &Connection,
        keyword: &str,
        tokens: &[String],
        fts: Option<&str>,
    ) -> Result<Arc<[u32]>, CatalogError> {
        if let Some((_, hit)) = self.postings.borrow().iter().find(|(k, _)| k == keyword) {
            return Ok(hit.clone());
        }
        let slots: Arc<[u32]> = if let Some(expr) = fts {
            let mut stmt = conn.prepare_cached("SELECT rowid FROM parts WHERE parts MATCH ?1")?;
            let mut cursor = stmt.query([expr])?;
            let mut slots = Vec::new();
            while let Some(row) = cursor.next()? {
                let id = row.get(0)?;
                slots.push(self.slot(id).ok_or_else(|| {
                    CatalogError::InvalidDatabase("目录快照已变更，请重新打开".into())
                })?);
            }
            slots.into()
        } else {
            self.short.as_ref().unwrap().find(self, tokens)?.into()
        };
        let mut cache = self.postings.borrow_mut();
        cache.push_front((keyword.to_owned(), slots.clone()));
        cache.truncate(4);
        Ok(slots)
    }

    pub(super) fn page(
        &self,
        conn: &Connection,
        q: &SearchQuery,
        limit: usize,
    ) -> Result<Option<Page>, CatalogError> {
        let keyword = q.keyword.as_deref().unwrap_or("").trim();
        let tokens = fts_tokens(keyword);
        let expr = fts_expression(&tokens);
        let price_filter = q.min_price.is_some() || q.max_price.is_some();
        // Keep SQLite BM25 relevance and the full LIKE fallback for catalogs
        // outside the bounded short-text cache.
        if tokens.len() > 32
            || (expr.is_some() && q.sort == SortBy::Relevance && !price_filter)
            || (!tokens.is_empty()
                && expr.is_none()
                && (self.short.is_none() || keyword.contains(['/', '\0'])))
        {
            return Ok(None);
        }
        let bucket = self.category(q);
        let first = q
            .first_category
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let second = q
            .second_category
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let groups: Vec<_> = self
            .groups
            .iter()
            .map(|g| {
                first.is_none_or(|s| s.eq_ignore_ascii_case(&g.first))
                    && second.is_none_or(|s| s.eq_ignore_ascii_case(&g.second))
            })
            .collect();
        let packages = if q.package.is_some() || !q.packages.is_empty() {
            Some(self.packages.matches(|s| {
                q.package
                    .as_deref()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .is_none_or(|v| s.eq_ignore_ascii_case(v))
                    && (q.packages.is_empty() || q.packages.iter().any(|p| p == s))
            }))
        } else {
            None
        };
        let brands = (!q.manufacturers.is_empty()).then(|| {
            self.brands
                .matches(|s| q.manufacturers.iter().any(|b| b == s))
        });
        let libraries = q
            .library_types
            .iter()
            .copied()
            .fold(0, |mask, lib| mask | library_bit(lib));
        let keep = |&i: &u32| {
            let r = &self.rows[i as usize];
            groups[r.group as usize]
                && (!q.in_stock_only || r.stock > 0)
                && (q.library_types.is_empty() || r.library & libraries != 0)
                && packages.as_ref().is_none_or(|v| v[r.package as usize])
                && brands.as_ref().is_none_or(|v| v[r.brand as usize])
                && (!price_filter
                    || (r.price >= 0.0
                        && q.min_price.is_none_or(|v| r.price >= v)
                        && q.max_price.is_none_or(|v| r.price <= v)))
        };
        let in_stock_order = bucket.is_some() && tokens.is_empty() && q.sort == SortBy::StockDesc;
        if in_stock_order
            && packages.is_none()
            && brands.is_none()
            && q.library_types.is_empty()
            && !price_filter
        {
            let ids = bucket.unwrap();
            let total = if q.in_stock_only {
                ids.partition_point(|&i| self.rows[i as usize].stock > 0)
            } else {
                ids.len()
            };
            return Ok(Some(self.page_rows(&ids[..total], q.offset, limit)));
        }
        let mut slots: Vec<u32> = if !tokens.is_empty() {
            match self.hits(conn, keyword, &tokens, expr.as_deref()) {
                Ok(hits) => hits,
                Err(CatalogError::Io(_)) if expr.is_none() => return Ok(None),
                Err(e) => return Err(e),
            }
            .iter()
            .copied()
            .filter(keep)
            .collect()
        } else if let Some(bucket) = bucket {
            bucket.iter().copied().filter(keep).collect()
        } else {
            (0..self.rows.len() as u32).filter(keep).collect()
        };
        if !in_stock_order && q.offset < slots.len() {
            let exact =
                (expr.is_some() && is_lcsc_shape(keyword)).then(|| keyword.to_ascii_uppercase());
            let compare = |&a: &u32, &b: &u32| {
                let a = &self.rows[a as usize];
                let b = &self.rows[b as usize];
                let primary = match q.sort {
                    SortBy::StockDesc => b.stock.cmp(&a.stock),
                    SortBy::PriceAsc => a.price.partial_cmp(&b.price).unwrap(),
                    SortBy::PriceDesc => b.price.partial_cmp(&a.price).unwrap(),
                    SortBy::Relevance if price_filter => {
                        // Legacy price-filtered relevance keeps scan order after an exact code.
                        let hit = |r: &Entry| {
                            exact.as_ref().is_some_and(|s| s.as_bytes() == self.code(r))
                        };
                        return hit(b).cmp(&hit(a)).then_with(|| a.id.cmp(&b.id));
                    }
                    SortBy::Relevance => std::cmp::Ordering::Equal,
                };
                primary
                    .then_with(|| self.code(a).cmp(self.code(b)))
                    .then_with(|| a.id.cmp(&b.id))
            };
            // Partition around the requested page. Sorting the entire catalog
            // or loading every matching datasheet is unnecessary.
            if q.offset > 0 {
                slots.select_nth_unstable_by(q.offset, compare);
            }
            let tail = &mut slots[q.offset..];
            if tail.len() > limit {
                tail.select_nth_unstable_by(limit, compare);
            }
            let take = limit.min(tail.len());
            tail[..take].sort_unstable_by(compare);
        }
        Ok(Some(self.page_rows(&slots, q.offset, limit)))
    }

    fn page_rows(&self, slots: &[u32], offset: usize, limit: usize) -> Page {
        Page {
            total: slots.len(),
            ids: slots
                .iter()
                .skip(offset)
                .take(limit)
                .map(|&i| self.rows[i as usize].id)
                .collect(),
        }
    }
}

// LIKE scans eight fields when a token is shorter than a trigram. Pool
// repeated metadata and URL prefixes, and keep the remaining literal text
// in a bounded arena. NUL separates fields, so substrings cannot span them.
#[derive(Default, Debug)]
struct ShortText {
    bytes: Vec<u8>,
    ends: Vec<[u32; 2]>,
    file: Option<(std::fs::File, u64, u32)>,
    prefixes: Dictionary,
}

impl ShortText {
    const LIMIT: usize = 120 * 1024 * 1024;
    fn append(&mut self, code: &str, mpn: &str, desc: &str, url: &str) -> bool {
        // Product links end in /<unique model>/C12345, unlike PDF URLs.
        // Interning that model as a directory would make the pool grow per row.
        let (mut prefix, mut tail) = url.rsplit_once('/').unwrap_or(("", url));
        if is_lcsc_shape(tail) {
            if let Some((parent, _)) = prefix.rsplit_once('/') {
                prefix = parent;
                tail = &url[parent.len() + 1..];
            }
        }
        if prefix.len() > 256
            || (self.prefixes.0.len() >= 2048 && !self.prefixes.0.contains_key(prefix))
        {
            (prefix, tail) = ("", url);
        }
        let start = self.bytes.len();
        if start + code.len() + mpn.len() + desc.len() + tail.len() + 4 > Self::LIMIT {
            return false;
        }
        for s in [code, mpn, desc, tail] {
            self.bytes.extend_from_slice(s.as_bytes());
            self.bytes.push(0);
        }
        self.bytes[start..].make_ascii_lowercase();
        self.ends
            .push([self.bytes.len() as u32, self.prefixes.intern(prefix)]);
        true
    }

    fn find(&self, index: &BrowseIndex, tokens: &[String]) -> std::io::Result<Vec<u32>> {
        let words: Vec<_> = tokens.iter().map(|s| s.to_ascii_lowercase()).collect();
        let filters: Vec<_> = words
            .iter()
            .map(|word| {
                let finder = memchr::memmem::Finder::new(word.as_bytes());
                let contains =
                    |name: &str| finder.find(name.to_ascii_lowercase().as_bytes()).is_some();
                let groups: Vec<_> = index
                    .groups
                    .iter()
                    .map(|g| contains(&g.first) || contains(&g.second))
                    .collect();
                let packages = index.packages.matches(contains);
                let brands = index.brands.matches(contains);
                let prefixes = self.prefixes.matches(contains);
                move |r: &Entry, prefix: u32, bytes: &[u8]| {
                    groups[r.group as usize]
                        || brands[r.brand as usize]
                        || packages[r.package as usize]
                        || prefixes[prefix as usize]
                        || finder.find(bytes).is_some()
                }
            })
            .collect();
        // Stream the large text section only for literal short-token queries.
        let mut slots = Vec::new();
        let mut buffer = Vec::new();
        let mut digest = crc32fast::Hasher::new();
        if let Some((mut file, start, _)) = self.file.as_ref().map(|(f, p, c)| (f, *p, *c)) {
            file.seek(SeekFrom::Start(start))?;
        }
        let mut base = 0;
        for (chunk, ends) in self.ends.chunks(4096).enumerate() {
            let end = ends.last().unwrap()[0] as usize;
            let data = if let Some((file, _, _)) = &self.file {
                buffer.resize(end - base, 0);
                (&*file).read_exact(&mut buffer)?;
                digest.update(&buffer);
                &buffer[..]
            } else {
                &self.bytes[base..end]
            };
            let mut left = 0;
            for (n, &[offset, prefix]) in ends.iter().enumerate() {
                let slot = chunk * 4096 + n;
                let right = offset as usize - base;
                if filters
                    .iter()
                    .all(|hit| hit(&index.rows[slot], prefix, &data[left..right]))
                {
                    slots.push(slot as u32);
                }
                left = right;
            }
            base = end;
        }
        if let Some((_, _, crc)) = &self.file {
            if digest.finalize() != *crc {
                return Err(std::io::Error::other("短词索引校验失败"));
            }
        }
        Ok(slots)
    }
}

fn text<'a>(row: &'a Row<'_>, column: usize) -> Result<&'a str, CatalogError> {
    let raw = row.get_ref(column)?;
    if raw == rusqlite::types::ValueRef::Null {
        return Ok("");
    }
    let s = raw.as_str().map_err(rusqlite::Error::from)?;
    Ok(s.split_once('\0').map_or(s, |(first, _)| first))
}

impl CatalogDb {
    /// Build once for a long-lived read-only snapshot. Reopen on replacement.
    pub fn prepare_browse_index(&mut self) -> Result<Vec<CategoryCount>, CatalogError> {
        let mut stmt = self.conn.prepare(
            r#"SELECT rowid,"First Category","Second Category",
            CAST(Stock AS INTEGER),"LCSC Part",Package,Manufacturer,"Library Type",Price,
            "MFR.Part",Description,Datasheet FROM parts ORDER BY rowid"#,
        )?;
        let mut cursor = stmt.query([])?;
        let mut index = BrowseIndex::default();
        index.short = Some(ShortText::default());
        let mut names = BTreeMap::new();
        let mut previous: Option<usize> = None;
        while let Some(row) = cursor.next()? {
            let first = text(row, 1)?;
            let second = text(row, 2)?;
            let group = match previous {
                Some(i) if index.groups[i].first == first && index.groups[i].second == second => i,
                _ => *names
                    .entry((first.to_owned(), second.to_owned()))
                    .or_insert_with(|| {
                        index.groups.push(CategoryCount {
                            first: first.into(),
                            second: second.into(),
                            count: 0,
                        });
                        index.groups.len() - 1
                    }),
            };
            previous = Some(group);
            index.groups[group].count += 1;
            let code = text(row, 4)?;
            let start = index.codes.len();
            index.codes.extend_from_slice(code.as_bytes());
            if index.codes.len() > u32::MAX as usize || index.rows.len() >= u32::MAX as usize {
                return Err(CatalogError::InvalidDatabase("目录超出内存索引容量".into()));
            }
            let lib = text(row, 7)?;
            let library = [
                LibraryType::Basic,
                LibraryType::Preferred,
                LibraryType::Extended,
                LibraryType::Unknown,
            ]
            .into_iter()
            .find(|v| {
                lib.eq_ignore_ascii_case(v.as_catalog_str())
                    && !matches!(row.get_ref(7), Ok(rusqlite::types::ValueRef::Null))
            });
            let price = parse_catalog_prices(text(row, 8)?)
                .into_iter()
                .map(|p| p.price)
                .filter(|p| p.is_finite() && *p >= 0.0)
                .reduce(f64::min)
                .unwrap_or(-1.0);
            index.rows.push(Entry {
                id: row.get(0)?,
                stock: row.get(3)?,
                price,
                code_start: start as u32,
                code_end: index.codes.len() as u32,
                group: group as u32,
                package: index.packages.intern(text(row, 5)?),
                brand: index.brands.intern(text(row, 6)?),
                library: library.map_or(0, library_bit),
                stock_order: 0,
            });
            if let Some(short) = &mut index.short {
                if !short.append(code, text(row, 9)?, text(row, 10)?, text(row, 11)?) {
                    index.short = None;
                }
            }
        }
        let mut order: Vec<u32> = (0..index.rows.len() as u32).collect();
        order.sort_unstable_by(|&i, &j| {
            let (a, b) = (&index.rows[i as usize], &index.rows[j as usize]);
            b.stock
                .cmp(&a.stock)
                .then_with(|| index.code(a).cmp(index.code(b)))
                .then_with(|| a.id.cmp(&b.id))
        });
        for (entry, slot) in index.rows.iter_mut().zip(order) {
            entry.stock_order = slot;
        }
        index.build_categories();
        let counts = names
            .into_values()
            .map(|i| index.groups[i].clone())
            .collect();
        self.browse = Some(index);
        Ok(counts)
    }
}
impl BrowseIndex {
    fn build_categories(&mut self) {
        let index = self;
        let keys: Vec<_> = index
            .groups
            .iter()
            .map(|g| (g.first.to_ascii_lowercase(), g.second.to_ascii_lowercase()))
            .collect();
        for (first, second) in &keys {
            index
                .categories
                .entry(first.clone())
                .or_default()
                .children
                .entry(second.clone())
                .or_default();
        }
        for entry in &index.rows {
            let slot = entry.stock_order;
            let (first, second) = &keys[index.rows[slot as usize].group as usize];
            let cat = index.categories.get_mut(first).unwrap();
            cat.all.push(slot);
            cat.children.get_mut(second).unwrap().push(slot);
        }
    }
}
