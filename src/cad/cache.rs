use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::UNIX_EPOCH;

use crate::cad::io::{open_document, LoadedDocument, OpenMode};
use crate::error::CadxError;

const MAX_CACHE_ENTRIES: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
struct CacheKey {
    canonical_path: PathBuf,
    modified_nanos: u128,
    file_len: u64,
    mode: OpenMode,
}

struct CacheEntry {
    key: CacheKey,
    doc: Arc<LoadedDocument>,
}

static DOC_CACHE: OnceLock<Mutex<VecDeque<CacheEntry>>> = OnceLock::new();

fn cache() -> &'static Mutex<VecDeque<CacheEntry>> {
    DOC_CACHE.get_or_init(|| Mutex::new(VecDeque::with_capacity(MAX_CACHE_ENTRIES)))
}

fn build_key(path: &Path, mode: OpenMode) -> Result<CacheKey, CadxError> {
    if !path.exists() {
        return Err(CadxError::FileNotFound(path.display().to_string()));
    }
    let canonical_path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let meta = fs::metadata(&canonical_path)?;
    let modified_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Ok(CacheKey {
        canonical_path,
        modified_nanos,
        file_len: meta.len(),
        mode,
    })
}

/// Open a CAD document via an in-memory LRU cache keyed by `(canonical_path, mtime, size, mode)`.
/// Returns `(Arc<LoadedDocument>, cache_hit)`.
pub fn open_cached(path: &Path, mode: OpenMode) -> Result<(Arc<LoadedDocument>, bool), CadxError> {
    let key = build_key(path, mode)?;
    if let Ok(mut guard) = cache().lock() {
        if let Some(pos) = guard.iter().position(|e| e.key == key) {
            let entry = guard.remove(pos).expect("position valid");
            let doc = Arc::clone(&entry.doc);
            guard.push_front(entry);
            return Ok((doc, true));
        }
    }

    let loaded = Arc::new(open_document(path, mode)?);
    if let Ok(mut guard) = cache().lock() {
        // Re-check in case a concurrent reader populated it.
        if let Some(pos) = guard.iter().position(|e| e.key == key) {
            let entry = guard.remove(pos).expect("position valid");
            let doc = Arc::clone(&entry.doc);
            guard.push_front(entry);
            return Ok((doc, true));
        }
        if guard.len() >= MAX_CACHE_ENTRIES {
            guard.pop_back();
        }
        guard.push_front(CacheEntry {
            key,
            doc: Arc::clone(&loaded),
        });
    }
    Ok((loaded, false))
}

/// Invalidate any cached entry for `path` (called after writes).
pub fn invalidate(path: &Path) {
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if let Ok(mut guard) = cache().lock() {
        guard.retain(|e| e.key.canonical_path != canonical && e.key.canonical_path != path);
    }
}
