use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::identity::Identity;
use crate::log;
use crate::model::{
    Decision, Item, ItemFilter, ItemId, ItemKind, ItemState, JobId, JobKind, JobOptions, JobState,
    ScannedItem,
};
use crate::paths::{decode_path, encode_path, lock};

const COMMIT_EVERY: Duration = Duration::from_millis(100);

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS jobs (
  id INTEGER PRIMARY KEY,
  kind TEXT NOT NULL,
  dest BLOB NOT NULL,
  dest_identity TEXT NOT NULL,
  state TEXT NOT NULL,
  options TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  finished_at INTEGER,
  scan_done INTEGER NOT NULL DEFAULT 0,
  files_total INTEGER NOT NULL DEFAULT 0,
  bytes_total INTEGER NOT NULL DEFAULT 0,
  files_done INTEGER NOT NULL DEFAULT 0,
  bytes_done INTEGER NOT NULL DEFAULT 0,
  files_failed INTEGER NOT NULL DEFAULT 0,
  conflicts INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS roots (
  job_id INTEGER NOT NULL, idx INTEGER NOT NULL, path BLOB NOT NULL, PRIMARY KEY (job_id, idx)
);
CREATE TABLE IF NOT EXISTS items (
  id INTEGER PRIMARY KEY,
  job_id INTEGER NOT NULL,
  root_idx INTEGER NOT NULL,
  rel BLOB NOT NULL,
  kind TEXT NOT NULL,
  size INTEGER NOT NULL,
  mtime_ns INTEGER NOT NULL,
  state TEXT NOT NULL,
  bytes_done INTEGER NOT NULL DEFAULT 0,
  dest_rel BLOB,
  decision TEXT,
  attempts INTEGER NOT NULL DEFAULT 0,
  error TEXT,
  hash BLOB
);
CREATE INDEX IF NOT EXISTS items_job_state ON items (job_id, state);
CREATE UNIQUE INDEX IF NOT EXISTS items_rel ON items (job_id, root_idx, rel);
CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
";

const ITEM_COLUMNS: &str = "id, job_id, root_idx, rel, kind, size, mtime_ns, state, bytes_done, dest_rel, decision, attempts, error, hash";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counters {
    pub files_total: u64,
    pub bytes_total: u64,
    pub files_done: u64,
    pub bytes_done: u64,
    pub files_failed: u64,
    pub conflicts: u64,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Delta {
    pub files_done: i64,
    pub bytes_done: i64,
    pub files_failed: i64,
    pub conflicts: i64,
}

#[derive(Debug, Clone)]
pub struct NewJob {
    pub kind: JobKind,
    pub dest: PathBuf,
    pub identity: Identity,
    pub state: JobState,
    pub options: JobOptions,
    pub created_at: i64,
    pub roots: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct JobRow {
    pub id: JobId,
    pub kind: JobKind,
    pub dest: PathBuf,
    pub identity: Identity,
    pub state: JobState,
    pub options: JobOptions,
    pub created_at: i64,
    pub finished_at: Option<i64>,
    pub scan_done: bool,
    pub counters: Counters,
    pub roots: Vec<PathBuf>,
}

pub type JournalResult<T> = Result<T, JournalError>;

#[derive(Debug)]
pub struct JournalError(pub String);

impl std::fmt::Display for JournalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "journal: {}", self.0)
    }
}

impl std::error::Error for JournalError {}

impl From<rusqlite::Error> for JournalError {
    fn from(err: rusqlite::Error) -> JournalError {
        JournalError(err.to_string())
    }
}

enum Op {
    AddJob(NewJob, Sender<JournalResult<JobId>>),
    InsertItems(
        JobId,
        Vec<ScannedItem>,
        Sender<JournalResult<Vec<(ItemId, ScannedItem)>>>,
    ),
    WriteItem(Box<Item>, Delta),
    SetJobState(JobId, JobState, Option<i64>),
    SetScanDone(JobId),
    SetCounters(JobId, Counters),
    RemoveJob(JobId),
    RetryFailed(JobId, Sender<JournalResult<u64>>),
    SetSetting(String, String),
    Flush(Sender<()>),
    Close(Sender<()>),
}

impl Op {
    fn is_sync(&self) -> bool {
        matches!(
            self,
            Op::AddJob(..)
                | Op::InsertItems(..)
                | Op::RetryFailed(..)
                | Op::Flush(_)
                | Op::Close(_)
        )
    }
}

struct Inner {
    tx: Sender<Op>,
    read: Mutex<Connection>,
    writer: Mutex<Option<JoinHandle<()>>>,
}

#[derive(Clone)]
pub struct Journal(Arc<Inner>);

fn configure(conn: &Connection) -> rusqlite::Result<()> {
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.busy_timeout(Duration::from_secs(10))
}

impl Journal {
    pub fn open(path: &Path) -> JournalResult<Journal> {
        let write_conn = Connection::open(path)?;
        configure(&write_conn)?;
        write_conn.execute_batch(SCHEMA)?;
        let read_conn = Connection::open(path)?;
        configure(&read_conn)?;
        let (tx, rx) = mpsc::channel();
        let writer = std::thread::Builder::new()
            .name("journal-writer".into())
            .spawn(move || writer_loop(write_conn, &rx))
            .map_err(|e| JournalError(e.to_string()))?;
        Ok(Journal(Arc::new(Inner {
            tx,
            read: Mutex::new(read_conn),
            writer: Mutex::new(Some(writer)),
        })))
    }

    fn send(&self, op: Op) {
        let _ = self.0.tx.send(op);
    }

    fn ask<T>(&self, build: impl FnOnce(Sender<T>) -> Op) -> Option<T> {
        let (tx, rx) = mpsc::channel();
        self.send(build(tx));
        rx.recv().ok()
    }

    pub fn flush(&self) {
        let _ = self.ask(Op::Flush);
    }

    pub fn close(&self) {
        let _ = self.ask(Op::Close);
        let handle = lock(&self.0.writer).take();
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }

    pub fn add_job(&self, job: NewJob) -> JournalResult<JobId> {
        self.ask(|reply| Op::AddJob(job, reply))
            .unwrap_or_else(|| Err(JournalError("writer stopped".into())))
    }

    /// Inserts a batch and returns the items that were new, with their ids. Items already present are ignored.
    pub fn insert_items(
        &self,
        job: JobId,
        items: Vec<ScannedItem>,
    ) -> JournalResult<Vec<(ItemId, ScannedItem)>> {
        self.ask(|reply| Op::InsertItems(job, items, reply))
            .unwrap_or_else(|| Err(JournalError("writer stopped".into())))
    }

    pub fn write_item(&self, item: &Item, delta: Delta) {
        self.send(Op::WriteItem(Box::new(item.clone()), delta));
    }

    pub fn set_job_state(&self, job: JobId, state: JobState, finished_at: Option<i64>) {
        self.send(Op::SetJobState(job, state, finished_at));
    }

    pub fn set_scan_done(&self, job: JobId) {
        self.send(Op::SetScanDone(job));
    }

    pub fn set_counters(&self, job: JobId, counters: Counters) {
        self.send(Op::SetCounters(job, counters));
    }

    pub fn remove_job(&self, job: JobId) {
        self.send(Op::RemoveJob(job));
    }

    pub fn set_setting(&self, key: &str, value: &str) {
        self.send(Op::SetSetting(key.to_owned(), value.to_owned()));
    }

    /// Moves every Failed item of the job back to Pending and returns how many moved.
    pub fn retry_failed(&self, job: JobId) -> JournalResult<u64> {
        self.ask(|reply| Op::RetryFailed(job, reply))
            .unwrap_or_else(|| Err(JournalError("writer stopped".into())))
    }

    pub fn setting(&self, key: &str) -> JournalResult<Option<String>> {
        let conn = lock(&self.0.read);
        Ok(conn
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .optional()?)
    }

    pub fn load_jobs(&self) -> JournalResult<Vec<JobRow>> {
        self.flush();
        let conn = lock(&self.0.read);
        let mut stmt = conn.prepare(
            "SELECT id, kind, dest, dest_identity, state, options, created_at, finished_at, scan_done,
                    files_total, bytes_total, files_done, bytes_done, files_failed, conflicts
             FROM jobs ORDER BY id",
        )?;
        let mut jobs = stmt
            .query_map([], job_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        let mut roots = conn.prepare("SELECT path FROM roots WHERE job_id = ?1 ORDER BY idx")?;
        for job in &mut jobs {
            job.roots = roots
                .query_map([job.id.0], |r| r.get::<_, Vec<u8>>(0))?
                .map(|bytes| bytes.map(|b| decode_path(&b)))
                .collect::<Result<Vec<_>, _>>()?;
        }
        Ok(jobs)
    }

    pub fn next_items(&self, job: JobId, after: ItemId, limit: u32) -> JournalResult<Vec<Item>> {
        let conn = lock(&self.0.read);
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT {ITEM_COLUMNS} FROM items
             WHERE job_id = ?1 AND id > ?2 AND state IN ('pending', 'copying', 'verifying')
             ORDER BY id LIMIT ?3"
        ))?;
        let items = stmt
            .query_map(params![job.0, after.0, limit], item_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        crate::check_invariant!(
            items.first().is_none_or(|first| first.id > after)
                && items.windows(2).all(|pair| pair[0].id < pair[1].id),
            "journal.next_items_order",
            "job {job} after item {after}"
        );
        Ok(items)
    }

    pub fn item(&self, id: ItemId) -> JournalResult<Option<Item>> {
        self.flush();
        let conn = lock(&self.0.read);
        Ok(conn
            .query_row(
                &format!("SELECT {ITEM_COLUMNS} FROM items WHERE id = ?1"),
                [id.0],
                item_from_row,
            )
            .optional()?)
    }

    pub fn items_page(
        &self,
        job: JobId,
        which: ItemFilter,
        offset: u64,
        limit: u64,
    ) -> JournalResult<(Vec<Item>, u64)> {
        self.flush();
        let filter = match which {
            ItemFilter::All => "1",
            ItemFilter::Conflicts => "state = 'conflict'",
            ItemFilter::Failed => "state = 'failed'",
            ItemFilter::Active => "state IN ('copying', 'verifying')",
        };
        let conn = lock(&self.0.read);
        let total: u64 = conn.query_row(
            &format!("SELECT COUNT(*) FROM items WHERE job_id = ?1 AND {filter}"),
            [job.0],
            |r| r.get(0),
        )?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {ITEM_COLUMNS} FROM items WHERE job_id = ?1 AND {filter} ORDER BY id LIMIT ?2 OFFSET ?3"
        ))?;
        let items = stmt
            .query_map(
                params![job.0, i64::try_from(limit).unwrap_or(i64::MAX), offset],
                item_from_row,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        Ok((items, total))
    }

    pub fn items_in_state(&self, job: JobId, state: ItemState) -> JournalResult<Vec<Item>> {
        self.flush();
        let conn = lock(&self.0.read);
        let mut stmt = conn.prepare(&format!(
            "SELECT {ITEM_COLUMNS} FROM items WHERE job_id = ?1 AND state = ?2 ORDER BY id"
        ))?;
        Ok(stmt
            .query_map(params![job.0, state.as_str()], item_from_row)?
            .collect::<Result<Vec<_>, _>>()?)
    }

    pub fn dirs_descending(&self, job: JobId) -> JournalResult<Vec<Item>> {
        self.flush();
        let conn = lock(&self.0.read);
        let mut stmt = conn.prepare(&format!(
            "SELECT {ITEM_COLUMNS} FROM items WHERE job_id = ?1 AND kind = 'dir' AND state = 'done' ORDER BY id DESC"
        ))?;
        Ok(stmt
            .query_map([job.0], item_from_row)?
            .collect::<Result<Vec<_>, _>>()?)
    }

    pub fn conflict_items(&self, job: JobId) -> JournalResult<Vec<Item>> {
        self.items_in_state(job, ItemState::Conflict)
    }

    pub fn unfinished_items(&self, job: JobId) -> JournalResult<u64> {
        self.flush();
        let conn = lock(&self.0.read);
        Ok(conn.query_row(
            "SELECT COUNT(*) FROM items WHERE job_id = ?1 AND state IN ('pending', 'copying', 'verifying', 'conflict')",
            [job.0],
            |r| r.get(0),
        )?)
    }

    pub fn failed_items(&self, job: JobId) -> JournalResult<u64> {
        self.flush();
        let conn = lock(&self.0.read);
        Ok(conn.query_row(
            "SELECT COUNT(*) FROM items WHERE job_id = ?1 AND state = 'failed'",
            [job.0],
            |r| r.get(0),
        )?)
    }

    /// Counters recomputed from the items, which the journal always has at least as fresh as its counters.
    pub fn recount(&self, job: JobId) -> JournalResult<Counters> {
        self.flush();
        let conn = lock(&self.0.read);
        let counters = conn.query_row(
            "SELECT
               COALESCE(SUM(kind != 'dir'), 0),
               COALESCE(SUM(CASE WHEN kind != 'dir' THEN size END), 0),
               COALESCE(SUM(kind != 'dir' AND state IN ('done', 'source_deleted', 'skipped')), 0),
               COALESCE(SUM(CASE WHEN kind != 'dir' AND state IN ('done', 'source_deleted', 'skipped') THEN size END), 0),
               COALESCE(SUM(kind != 'dir' AND state = 'failed'), 0),
               COALESCE(SUM(state = 'conflict'), 0)
             FROM items WHERE job_id = ?1",
            [job.0],
            |r| {
                Ok(Counters {
                    files_total: r.get(0)?,
                    bytes_total: r.get(1)?,
                    files_done: r.get(2)?,
                    bytes_done: r.get(3)?,
                    files_failed: r.get(4)?,
                    conflicts: r.get(5)?,
                })
            },
        )?;
        Ok(counters)
    }
}

fn writer_loop(mut conn: Connection, rx: &Receiver<Op>) {
    let mut pending: Vec<Op> = Vec::new();
    let mut deadline = Instant::now();
    loop {
        let received = if pending.is_empty() {
            rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
        } else {
            rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        };
        match received {
            Ok(op) => {
                if pending.is_empty() {
                    deadline = Instant::now() + COMMIT_EVERY;
                }
                let closing = matches!(op, Op::Close(_));
                let sync = op.is_sync();
                pending.push(op);
                if sync || Instant::now() >= deadline {
                    commit(&mut conn, &mut pending);
                }
                if closing {
                    return;
                }
            }
            Err(RecvTimeoutError::Timeout) => commit(&mut conn, &mut pending),
            Err(RecvTimeoutError::Disconnected) => {
                commit(&mut conn, &mut pending);
                return;
            }
        }
    }
}

enum Reply {
    None,
    Job(Sender<JournalResult<JobId>>, JournalResult<JobId>),
    Items(
        Sender<JournalResult<Vec<(ItemId, ScannedItem)>>>,
        JournalResult<Vec<(ItemId, ScannedItem)>>,
    ),
    Count(Sender<JournalResult<u64>>, JournalResult<u64>),
    Ack(Sender<()>),
}

fn commit(conn: &mut Connection, pending: &mut Vec<Op>) {
    if pending.is_empty() {
        return;
    }
    let ops = std::mem::take(pending);
    let mut replies = Vec::new();
    let result = conn
        .transaction()
        .map_err(JournalError::from)
        .and_then(|tx| {
            for op in ops {
                replies.push(apply(&tx, op));
            }
            tx.commit().map_err(JournalError::from)
        });
    if let Err(err) = &result {
        log::line(&format!("journal commit failed: {err}"));
    }
    for reply in replies {
        deliver(reply, &result);
    }
}

fn deliver(reply: Reply, committed: &JournalResult<()>) {
    let failure = || {
        JournalError(
            committed
                .as_ref()
                .err()
                .map_or_else(String::new, |e| e.0.clone()),
        )
    };
    match reply {
        Reply::None => {}
        Reply::Job(tx, value) => {
            let _ = tx.send(committed.as_ref().map_err(|_| failure()).and(value));
        }
        Reply::Items(tx, value) => {
            let _ = tx.send(committed.as_ref().map_err(|_| failure()).and(value));
        }
        Reply::Count(tx, value) => {
            let _ = tx.send(committed.as_ref().map_err(|_| failure()).and(value));
        }
        Reply::Ack(tx) => {
            let _ = tx.send(());
        }
    }
}

fn apply(tx: &rusqlite::Transaction<'_>, op: Op) -> Reply {
    match op {
        Op::AddJob(job, reply) => Reply::Job(reply, add_job(tx, &job)),
        Op::InsertItems(job, items, reply) => Reply::Items(reply, insert_items(tx, job, items)),
        Op::WriteItem(item, delta) => {
            crate::check_invariant!(
                delta.files_done >= 0 && delta.bytes_done >= 0 && delta.files_failed >= 0,
                "journal.negative_progress_delta",
                "job {} item {}: {delta:?}",
                item.job,
                item.id
            );
            crate::check_invariant!(
                item.kind == ItemKind::Dir || item.bytes_done <= item.size,
                "journal.watermark_beyond_size",
                "job {} item {}: {} of {} bytes",
                item.job,
                item.id,
                item.bytes_done,
                item.size
            );
            log_failure("write item", write_item(tx, &item, delta));
            Reply::None
        }
        Op::SetJobState(job, state, finished_at) => {
            let json = serde_json::to_string(&state).unwrap_or_default();
            log_failure(
                "set job state",
                tx.execute(
                    "UPDATE jobs SET state = ?2, finished_at = COALESCE(?3, finished_at) WHERE id = ?1",
                    params![job.0, json, finished_at],
                )
                .map(|_| ()),
            );
            Reply::None
        }
        Op::SetScanDone(job) => {
            log_failure(
                "scan done",
                tx.execute("UPDATE jobs SET scan_done = 1 WHERE id = ?1", [job.0])
                    .map(|_| ()),
            );
            Reply::None
        }
        Op::SetCounters(job, c) => {
            log_failure(
                "set counters",
                tx.execute(
                    "UPDATE jobs SET files_total = ?2, bytes_total = ?3, files_done = ?4, bytes_done = ?5,
                         files_failed = ?6, conflicts = ?7 WHERE id = ?1",
                    params![
                        job.0,
                        c.files_total,
                        c.bytes_total,
                        c.files_done,
                        c.bytes_done,
                        c.files_failed,
                        c.conflicts
                    ],
                )
                .map(|_| ()),
            );
            Reply::None
        }
        Op::RemoveJob(job) => {
            for sql in [
                "DELETE FROM items WHERE job_id = ?1",
                "DELETE FROM roots WHERE job_id = ?1",
                "DELETE FROM jobs WHERE id = ?1",
            ] {
                log_failure("remove job", tx.execute(sql, [job.0]).map(|_| ()));
            }
            Reply::None
        }
        Op::RetryFailed(job, reply) => Reply::Count(reply, retry_failed(tx, job)),
        Op::SetSetting(key, value) => {
            log_failure(
                "set setting",
                tx.execute(
                    "INSERT INTO settings (key, value) VALUES (?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    params![key, value],
                )
                .map(|_| ()),
            );
            Reply::None
        }
        Op::Flush(reply) | Op::Close(reply) => Reply::Ack(reply),
    }
}

fn log_failure(what: &str, result: rusqlite::Result<()>) {
    if let Err(err) = result {
        log::line(&format!("journal {what} failed: {err}"));
    }
}

fn add_job(tx: &rusqlite::Transaction<'_>, job: &NewJob) -> JournalResult<JobId> {
    tx.execute(
        "INSERT INTO jobs (kind, dest, dest_identity, state, options, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            kind_str(job.kind),
            encode_path(&job.dest),
            to_json(&job.identity)?,
            to_json(&job.state)?,
            to_json(&job.options)?,
            job.created_at
        ],
    )?;
    let id = tx.last_insert_rowid();
    for (idx, root) in job.roots.iter().enumerate() {
        tx.execute(
            "INSERT INTO roots (job_id, idx, path) VALUES (?1, ?2, ?3)",
            params![id, idx, encode_path(root)],
        )?;
    }
    Ok(JobId(id))
}

fn insert_items(
    tx: &rusqlite::Transaction<'_>,
    job: JobId,
    items: Vec<ScannedItem>,
) -> JournalResult<Vec<(ItemId, ScannedItem)>> {
    let mut stmt = tx.prepare_cached(
        "INSERT OR IGNORE INTO items (job_id, root_idx, rel, kind, size, mtime_ns, state, error)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?;
    let mut inserted = Vec::with_capacity(items.len());
    let mut files = 0i64;
    let mut bytes = 0i64;
    for item in items {
        let changed = stmt.execute(params![
            job.0,
            item.root_idx,
            encode_path(&item.rel),
            item.kind.as_str(),
            item.size,
            item.mtime_ns,
            if item.failure.is_some() {
                "failed"
            } else {
                "pending"
            },
            item.failure
        ])?;
        if changed == 1 {
            if item.kind != ItemKind::Dir {
                files += 1;
                bytes += i64::try_from(item.size).unwrap_or(i64::MAX);
            }
            inserted.push((ItemId(tx.last_insert_rowid()), item));
        }
    }
    tx.execute(
        "UPDATE jobs SET files_total = files_total + ?2, bytes_total = bytes_total + ?3 WHERE id = ?1",
        params![job.0, files, bytes],
    )?;
    Ok(inserted)
}

fn write_item(tx: &rusqlite::Transaction<'_>, item: &Item, delta: Delta) -> rusqlite::Result<()> {
    tx.prepare_cached(
        "UPDATE items SET state = ?2, bytes_done = ?3, dest_rel = ?4, decision = ?5, attempts = ?6,
             error = ?7, hash = ?8, size = ?9, mtime_ns = ?10 WHERE id = ?1",
    )?
    .execute(params![
        item.id.0,
        item.state.as_str(),
        item.bytes_done,
        item.dest_rel.as_deref().map(encode_path),
        item.decision.map(Decision::as_str),
        item.attempts,
        item.error,
        item.hash.as_ref().map(<[u8; 16]>::as_slice),
        item.size,
        item.mtime_ns
    ])?;
    if delta.files_done != 0
        || delta.bytes_done != 0
        || delta.files_failed != 0
        || delta.conflicts != 0
    {
        tx.prepare_cached(
            "UPDATE jobs SET files_done = files_done + ?2, bytes_done = bytes_done + ?3,
                 files_failed = files_failed + ?4, conflicts = conflicts + ?5 WHERE id = ?1",
        )?
        .execute(params![
            item.job.0,
            delta.files_done,
            delta.bytes_done,
            delta.files_failed,
            delta.conflicts
        ])?;
    }
    Ok(())
}

fn retry_failed(tx: &rusqlite::Transaction<'_>, job: JobId) -> JournalResult<u64> {
    let moved = tx.execute(
        "UPDATE items SET state = 'pending', attempts = 0, error = NULL, bytes_done = 0
         WHERE job_id = ?1 AND state = 'failed'",
        [job.0],
    )?;
    tx.execute("UPDATE jobs SET files_failed = 0 WHERE id = ?1", [job.0])?;
    Ok(moved as u64)
}

fn to_json<T: serde::Serialize>(value: &T) -> JournalResult<String> {
    serde_json::to_string(value).map_err(|e| JournalError(e.to_string()))
}

fn from_json<T: serde::de::DeserializeOwned>(text: &str) -> rusqlite::Result<T> {
    serde_json::from_str(text).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    })
}

fn kind_str(kind: JobKind) -> &'static str {
    match kind {
        JobKind::Copy => "copy",
        JobKind::Move => "move",
    }
}

fn bad_column(index: usize, what: &str) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        index,
        rusqlite::types::Type::Text,
        what.to_owned().into(),
    )
}

fn job_from_row(row: &Row<'_>) -> rusqlite::Result<JobRow> {
    let kind: String = row.get(1)?;
    let dest: Vec<u8> = row.get(2)?;
    let identity: String = row.get(3)?;
    let state: String = row.get(4)?;
    let options: String = row.get(5)?;
    Ok(JobRow {
        id: JobId(row.get(0)?),
        kind: match kind.as_str() {
            "copy" => JobKind::Copy,
            "move" => JobKind::Move,
            _ => return Err(bad_column(1, "unknown job kind")),
        },
        dest: decode_path(&dest),
        identity: from_json(&identity)?,
        state: from_json(&state)?,
        options: from_json(&options)?,
        created_at: row.get(6)?,
        finished_at: row.get(7)?,
        scan_done: row.get::<_, i64>(8)? != 0,
        counters: Counters {
            files_total: row.get(9)?,
            bytes_total: row.get(10)?,
            files_done: row.get(11)?,
            bytes_done: row.get(12)?,
            files_failed: row.get(13)?,
            conflicts: row.get(14)?,
        },
        roots: Vec::new(),
    })
}

fn item_from_row(row: &Row<'_>) -> rusqlite::Result<Item> {
    let rel: Vec<u8> = row.get(3)?;
    let kind: String = row.get(4)?;
    let state: String = row.get(7)?;
    let dest_rel: Option<Vec<u8>> = row.get(9)?;
    let decision: Option<String> = row.get(10)?;
    let hash: Option<Vec<u8>> = row.get(13)?;
    Ok(Item {
        id: ItemId(row.get(0)?),
        job: JobId(row.get(1)?),
        root_idx: row.get(2)?,
        rel: decode_path(&rel),
        kind: ItemKind::parse(&kind).ok_or_else(|| bad_column(4, "unknown item kind"))?,
        size: row.get(5)?,
        mtime_ns: row.get(6)?,
        state: ItemState::parse(&state).ok_or_else(|| bad_column(7, "unknown item state"))?,
        bytes_done: row.get(8)?,
        dest_rel: dest_rel.map(|b| decode_path(&b)),
        decision: decision.as_deref().and_then(Decision::parse),
        attempts: row.get(11)?,
        error: row.get(12)?,
        hash: hash.and_then(|h| <[u8; 16]>::try_from(h).ok()),
    })
}
