use std::ffi::OsStr;
use std::fs::{self, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::model::{ItemKind, ScannedItem};

const FIRST_BATCH: usize = 256;
const BATCH: usize = 10_000;
const MAX_BATCH_AGE: Duration = Duration::from_millis(500);

pub fn mtime_ns(meta: &Metadata) -> i64 {
    meta.modified().map_or(0, system_time_ns)
}

pub fn system_time_ns(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_nanos()).unwrap_or(i64::MAX),
        Err(e) => -i64::try_from(e.duration().as_nanos()).unwrap_or(i64::MAX),
    }
}

pub fn ns_to_system_time(ns: i64) -> SystemTime {
    let magnitude = Duration::from_nanos(ns.unsigned_abs());
    if ns >= 0 {
        UNIX_EPOCH + magnitude
    } else {
        UNIX_EPOCH - magnitude
    }
}

fn kind_of(meta: &Metadata) -> ItemKind {
    let file_type = meta.file_type();
    if file_type.is_symlink() {
        ItemKind::Symlink
    } else if file_type.is_dir() {
        ItemKind::Dir
    } else {
        ItemKind::File
    }
}

struct Batcher<'a> {
    items: Vec<ScannedItem>,
    limit: usize,
    started: Instant,
    sink: &'a mut dyn FnMut(Vec<ScannedItem>) -> bool,
}

impl Batcher<'_> {
    fn push(&mut self, item: ScannedItem) -> bool {
        self.items.push(item);
        if self.items.len() >= self.limit || self.started.elapsed() >= MAX_BATCH_AGE {
            return self.flush();
        }
        true
    }

    fn flush(&mut self) -> bool {
        self.limit = BATCH;
        self.started = Instant::now();
        if self.items.is_empty() {
            return true;
        }
        (self.sink)(std::mem::take(&mut self.items))
    }
}

fn unreadable(root_idx: u32, rel: PathBuf, meta: &Metadata, err: &io::Error) -> ScannedItem {
    ScannedItem {
        root_idx,
        rel,
        kind: ItemKind::Dir,
        size: 0,
        mtime_ns: mtime_ns(meta),
        failure: Some(format!("cannot read directory: {err}")),
    }
}

/// Walks `root` depth first, handing items to `sink` in batches. A directory is always emitted before its
/// contents. `sink` returns false to stop the walk. Returns whether the walk ran to its end.
pub fn scan_root(
    root_idx: u32,
    root: &Path,
    name: &OsStr,
    sink: &mut dyn FnMut(Vec<ScannedItem>) -> bool,
) -> io::Result<bool> {
    let meta = fs::symlink_metadata(root)?;
    let mut batcher = Batcher {
        items: Vec::new(),
        limit: FIRST_BATCH,
        started: Instant::now(),
        sink,
    };
    let kind = kind_of(&meta);
    if kind != ItemKind::Dir {
        let item = ScannedItem {
            root_idx,
            rel: PathBuf::from(name),
            kind,
            size: if kind == ItemKind::File {
                meta.len()
            } else {
                0
            },
            mtime_ns: mtime_ns(&meta),
            failure: None,
        };
        return Ok(batcher.push(item) && batcher.flush());
    }
    let mut stack: Vec<(PathBuf, PathBuf, Metadata)> =
        vec![(root.to_path_buf(), PathBuf::from(name), meta)];
    while let Some((dir, rel, dir_meta)) = stack.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) => {
                if !batcher.push(unreadable(root_idx, rel, &dir_meta, &err)) {
                    return Ok(false);
                }
                continue;
            }
        };
        let item = ScannedItem {
            root_idx,
            rel: rel.clone(),
            kind: ItemKind::Dir,
            size: 0,
            mtime_ns: mtime_ns(&dir_meta),
            failure: None,
        };
        if !batcher.push(item) {
            return Ok(false);
        }
        let mut subdirs = Vec::new();
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(err) => {
                    let failed = unreadable(root_idx, rel.join("?"), &dir_meta, &err);
                    if !batcher.push(failed) {
                        return Ok(false);
                    }
                    continue;
                }
            };
            let child_rel = rel.join(entry.file_name());
            let Ok(child_meta) = entry.metadata() else {
                let failed = ScannedItem {
                    root_idx,
                    rel: child_rel,
                    kind: ItemKind::File,
                    size: 0,
                    mtime_ns: 0,
                    failure: Some("cannot read file attributes".to_owned()),
                };
                if !batcher.push(failed) {
                    return Ok(false);
                }
                continue;
            };
            match kind_of(&child_meta) {
                ItemKind::Dir => subdirs.push((entry.path(), child_rel, child_meta)),
                kind => {
                    let item = ScannedItem {
                        root_idx,
                        rel: child_rel,
                        kind,
                        size: if kind == ItemKind::File {
                            child_meta.len()
                        } else {
                            0
                        },
                        mtime_ns: mtime_ns(&child_meta),
                        failure: None,
                    };
                    if !batcher.push(item) {
                        return Ok(false);
                    }
                }
            }
        }
        stack.extend(subdirs.into_iter().rev());
    }
    Ok(batcher.flush())
}
