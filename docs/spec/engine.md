# Transfer engine

xfer copies and moves files between local disks and network shares (SMB first) on Windows, macOS and Linux. It is
built for transfers that run for days: every file is tracked in a journal, a crash or a lost share resumes where it
stopped, nothing is ever overwritten without a decision, and a source file is deleted only after its copy is verified.

The engine lives in `crates/xfer-core`. One process at a time owns it: the daemon (`docs/spec/ipc.md`).

## Measured basis

Measured on the reference setup (Windows 11, 10 GbE, SMB 3.1.1 multichannel to a two-disk RAID10 NAS whose disks cap
writes near 230 MB/s at the time of the test):

| Copy to the share | robocopy | CopyFileExW | Sequential 8-32 MiB writes | Create-direct, 32 parallel |
| --- | --- | --- | --- | --- |
| one 8 GiB file | 226-237 MB/s | 226-228 MB/s | 224-229 MB/s | n/a |
| 10 000 files of 4-64 KiB | 34.8 s (`/MT:32`) | 19.2 s | n/a | 16.3 s |

What the engine takes from it:

- Large files are written sequentially in 16 MiB chunks, in order, with no preallocation. Preallocating (`set_len`)
  and out-of-order positional writes cost about 15% on the NAS. A reader thread reads ahead (up to 4 chunks) so a
  slow source and a slow destination overlap.
- Small files are created directly under their final name with `create_new` and written in one go, 32 at a time.
  A per-file fsync costs 3-5x and a per-file rename about 3x on SMB, so small files get neither.
- Every tool hits the same disk ceiling on large files. The engine's job there is parity plus resumability.

## Data model

```rust
pub struct JobId(pub i64);
pub struct ItemId(pub i64);

pub enum JobKind { Copy, Move }

pub enum JobState {
    Queued,                       // waiting for its destination volume to be free (one running job per volume)
    Running,                      // scanning and/or copying
    Paused,                       // by the user; checkpointed
    Waiting { reason: WaitReason, since: i64, retry_at: i64 },
    Done,                         // every item Done/SourceDeleted/Skipped
    DoneWithErrors,               // finished, at least one item Failed
    Cancelled,
}

pub enum WaitReason {
    DestinationUnreachable,       // share gone, network error, ENOENT under a directory xfer created
    SourceUnreachable,
    DestinationChanged,           // the destination root's filesystem identity no longer matches (unmounted mount point)
    DiskFull,
}

pub enum ItemKind { File, Dir, Symlink }

pub enum ItemState {
    Pending,
    Copying,                      // bytes_done is the durable watermark (large files) or 0 (small files)
    Conflict,                     // destination exists and is not ours; waits for a Decision
    Verifying,
    Done,
    SourceDeleted,                // move only, after Done
    Skipped,                      // by a decision, or an unsupported item (reason in `error`)
    Failed,                       // permanent error, reason in `error`
}

pub enum Decision { Overwrite, Skip, KeepBoth, OverwriteIfNewer }

pub enum Verify { Size, Hash }   // Size: length and mtime; Hash: xxh3-128 of the source while reading vs a re-read of the destination
```

An item is one entry under a source root: the root itself for a dropped file, or every file, directory and symlink
under a dropped directory. Its destination is `dest / <root name> / <rel>`, or `dest / dest_rel` after KeepBoth.

### Item transitions

```
Pending ──(dest free)──────────────▶ Copying ──▶ Verifying ──▶ Done ──(Move)──▶ SourceDeleted
Pending ──(dest exists, not ours)──▶ Conflict
Conflict ──Overwrite / KeepBoth / OverwriteIfNewer(newer)──▶ Copying
Conflict ──Skip / OverwriteIfNewer(not newer)──────────────▶ Skipped
Copying ──transient error──▶ Copying (job goes Waiting; resumes from the watermark)
Copying ──permanent error (after 3 attempts)──▶ Failed
any non-terminal ──job Cancelled──▶ unchanged (the job stops; .part files are removed)
```

Done, SourceDeleted, Skipped and Failed are terminal. `Retry failed` moves Failed items back to Pending.

## Writing a file

- **Small file** (size <= 8 MiB): `create_new` the final path, write it whole, close, set mtime. If `create_new`
  finds the path taken, read the destination: when its bytes are a prefix of the source (a copy xfer started before a
  crash, or an identical file), the item is ours and is rewritten with `truncate`; otherwise it is a Conflict. A small
  file is never written over anything that is not a prefix of itself, so nothing is lost.
- **Large file** (size > 8 MiB): write `<dir>/.<name>.xfer-<item id>` (hidden attribute set on Windows). Every 256 MiB
  or 10 s, flush the data (`sync_data` / `FlushFileBuffers`) and then persist `bytes_done`. The watermark is never
  ahead of durable data. On resume, a part file shorter than the watermark restarts the file at 0; a longer one is
  truncated to the watermark and continued. At the end: flush, set mtime, then rename into place without replacing
  (`MoveFileExW` without `MOVEFILE_REPLACE_EXISTING`, `renameat2(RENAME_NOREPLACE)` on Linux with a check-then-rename
  fallback where the filesystem rejects the flag, `renamex_np(RENAME_EXCL)` on macOS). A taken name at that point is a
  Conflict; the part file stays until the decision.
- **Overwrite** always writes a part file and replaces the old file only after the new one is complete, small files
  included. The old file is intact until the moment of the rename.
- **KeepBoth** picks `name (2).ext`, `name (3).ext`, ... the first free name, and records it in `dest_rel`.
- **Directories** are created as needed. Directory mtimes are set after their contents finish (best effort).
- **Symlinks** (Unix sources) are recreated as symlinks; a destination that refuses them (SMB) makes the item Skipped
  with the reason. Symlinked directories are never followed. Windows junctions and other reparse points are Skipped
  with the reason.
- **Same volume, Move**: a plain rename, no data copied.
- **Same SMB share, Copy** on Windows (source and destination volume serial and UNC root match): `CopyFileExW`, which
  lets the server copy without sending the data over the network. Its progress callback feeds progress and honours
  pause (the file restarts from 0 on resume). On Linux, `copy_file_range` is tried first for every file and falls
  back to the read/write path.
- **Names the destination cannot hold** (Windows reserved names and characters, a trailing dot or space, on a Windows or
  SMB destination) are Failed with the reason. Names are never changed silently. A destination name that differs from
  another only by case meets `create_new`'s collision and becomes a Conflict like any other.

## Moving

An item's source is deleted only after it reached Done, and for Move the default `Verify` is `Hash`. Directories are
removed after all their items reached SourceDeleted, only when empty. A Move never deletes a source whose copy was
Skipped or Failed.

## Errors

Every I/O error is classified once, in `crates/xfer-core/src/error.rs`:

- **Transient, destination**: Windows 53, 55, 59, 64, 67, 121, 1231, 1236, 21; Unix EIO, ENOTCONN, EHOSTDOWN,
  EHOSTUNREACH, ETIMEDOUT, ESTALE, ECONNRESET, ENETDOWN, ENETUNREACH, ECONNABORTED; ENOENT on a directory xfer
  created in this job. The job goes Waiting(DestinationUnreachable).
- **Transient, source**: the same set on a source path. Waiting(SourceUnreachable).
- **Full**: ERROR_DISK_FULL 112, ERROR_HANDLE_DISK_FULL 39, ENOSPC, EDQUOT. Waiting(DiskFull).
- **Retry in place**: ERROR_SHARING_VIOLATION 32, ERROR_LOCK_VIOLATION 33, EBUSY: 3 attempts, 1 s apart, then Failed.
- **Permanent**: everything else (access denied, name too long, invalid name): 3 attempts, then the item is Failed and
  the job carries on.

A Waiting job stops its workers at a checkpoint and probes every `retry_at` with backoff 1, 2, 4, 8, 15, 30 s, then
every 30 s forever. A probe stats the destination root and checks its identity. When the probe passes, the job goes
back to Running and continues from the journal. `Retry now` probes at once.

## Destination identity

When a job is created, the destination root's identity is recorded: on Windows the volume serial number and the
canonical UNC root (`\\server\share`) or drive root; on Unix `st_dev` and the `statfs` filesystem type. The identity
is checked when a job starts or resumes, every 2 s while it runs, and before every directory xfer creates (the parent's
`st_dev` / volume serial must match). A mismatch is Waiting(DestinationChanged). xfer never writes into a mount point
whose share is not mounted.

## Scheduling

- A job scans its sources in a streaming walk and inserts items in batches of 10 000 per transaction. Copying starts
  with the first batch. `scan_done` flips when the walk ends; totals grow until then.
- Per job: 32 workers for small files, 2 for large files (sequential writes to spinning disks lose to seeks beyond
  that). Both counts are settings.
- One running job per destination identity; others to the same destination stay Queued. Jobs to different
  destinations run side by side. `Start now` runs a queued job alongside.
- A global bandwidth limit (setting, off by default) is a token bucket shared by every worker.
- While any job is Running, the daemon holds a sleep inhibitor: `SetThreadExecutionState(ES_CONTINUOUS |
  ES_SYSTEM_REQUIRED)` on Windows, an `IOPMAssertionCreateWithName(kIOPMAssertionTypePreventUserIdleSystemSleep)`
  on macOS, `systemd-inhibit --what=sleep` (a child process held open) on Linux.
- Pause: workers finish their current chunk, checkpoint, stop. A paused job survives a restart as Paused.
- Cancel: workers stop, part files of this job are removed, items already Done stay. Moves never undo a deletion.

## Journal

SQLite (bundled `rusqlite`), WAL, `synchronous=NORMAL`, at `<data dir>/xfer/journal.db` (`%LOCALAPPDATA%\xfer`,
`~/Library/Application Support/xfer`, `$XDG_DATA_HOME/xfer`). With `NORMAL`, a power loss can drop the last commits:
the journal then lags the disk, never leads it, and a lagging item is redone safely.

```sql
CREATE TABLE jobs (
  id INTEGER PRIMARY KEY,
  kind TEXT NOT NULL,                 -- copy | move
  dest BLOB NOT NULL,                 -- path bytes (see below)
  dest_identity TEXT NOT NULL,        -- JSON
  state TEXT NOT NULL,                -- JobState as JSON
  options TEXT NOT NULL,              -- JSON: verify, conflict policy, worker counts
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
CREATE TABLE roots (job_id INTEGER NOT NULL, idx INTEGER NOT NULL, path BLOB NOT NULL, PRIMARY KEY (job_id, idx));
CREATE TABLE items (
  id INTEGER PRIMARY KEY,
  job_id INTEGER NOT NULL,
  root_idx INTEGER NOT NULL,
  rel BLOB NOT NULL,                  -- relative to the root's parent, so it starts with the root's name
  kind TEXT NOT NULL,
  size INTEGER NOT NULL,
  mtime_ns INTEGER NOT NULL,
  state TEXT NOT NULL,
  bytes_done INTEGER NOT NULL DEFAULT 0,
  dest_rel BLOB,                      -- set by KeepBoth
  decision TEXT,
  attempts INTEGER NOT NULL DEFAULT 0,
  error TEXT,
  hash BLOB
);
CREATE INDEX items_job_state ON items (job_id, state);
CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
```

Paths are stored as bytes: the raw `OsStr` bytes on Unix, and on Windows the UTF-16 units as little-endian bytes, so
ill-formed names round-trip. Item state changes are batched and committed every 100 ms by one writer thread; job
counters are updated in the same transaction. Nothing outside `crates/xfer-core/src/journal.rs` runs SQL.
