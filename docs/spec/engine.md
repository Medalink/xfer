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

A later run with the finished engine (`e2e/run.mjs` scenario 7, from a normal PowerShell session, fresh data for every
run, runs alternating between the tools) on the same NAS:

| Copy to the share | robocopy | xfer |
| --- | --- | --- |
| 10 000 files, 325 MiB | 33.0-43.4 s (`/MT:32`, four runs) | 21.7-30.4 s (1.4-1.7x, three runs) |
| one 4 GiB file | 26.7 s mean (`/J`, three runs) | 31.6 s mean (0.84x, three runs) |
| one 8 GiB file, NAS at 120-150 MiB/s | 55.7 s mean (`/J`, two runs) | 66.4 s mean (0.84x, two runs) |

Two things set the large-file number:

- A flush (`FlushFileBuffers`) makes the NAS commit what it holds and leaves the link idle meanwhile. A plain copy loop
  that flushed every 256 MiB took 45.5 s per 4 GiB, one that flushed only at the end 30.8 s, one that never flushed
  28.3 s, robocopy `/J` 27.1 s. The engine therefore flushes and records its watermark every 2 GiB or 30 s, not every
  256 MiB (44.4 s down to 31.6 s), and once more at the end. A crash costs at most 2 GiB or 30 s of copying again.
- The remaining 15% is the end flush: robocopy returns while the NAS still holds the file in memory, xfer returns when
  the NAS has committed it, because the journal only says Done, and a Move only deletes the source, for data the share
  holds. Flushing from a second thread (the flush still blocks the NAS), four positional writers on separate handles,
  unbuffered writes and write-through (4 MiB/s with one write in flight) all measured no faster or far slower, so the
  single sequential writer stays.

A check of the 2 GiB / 30 s checkpoint build on 2026-12-06 (`bench.mjs`-style runs alternating between tools, fresh
destination every run, NAS at 100-200 MB/s that day, run-to-run spread large) shows the single-writer engine at or
ahead of every other tool on all three shapes, so no copy-method switch was added:

| Copy to the share | robocopy | Copy-Item | xfer |
| --- | --- | --- | --- |
| one 8 GiB file | 82.6-86.6 s (`/J`, two runs) | 84.8-86.7 s (two runs) | 60.2-61.1 s (three runs, 1.4x) |
| 10 000 files of 4-64 KiB, 352 MiB | 32.2-73.5 s (`/MT:32`, three runs) | 117-163 s (three runs) | 26.0-39.6 s (three runs) |
| mixed: 4, 5, 6, 7 GiB files plus 10 000 small files, 22.3 GiB | 176.7 and 264.9 s (`/MT:32 /J`) | 609 and 1022 s | 122.7 and 142.9 s |

Tried and not kept: reading in 64 MiB chunks when the source is a spinning disk (seek-penalty detection). Copying a
7.6 GiB and an 11.7 GiB file from the HDD to the NAS took 86.4-88.0 s (16 MiB) and 86.7 s (64 MiB), because the share, not
the source disk, set the rate. The earlier 25% gain does not appear when the share is the limit.

Hash verification on the share, measured on 2026-12-07 (eight files of 3.0-3.8 GiB, 28 GiB per run, a distinct set of
files per run so nothing is cached on the source, fresh destination every run, 90 s between runs, runs alternating
between builds, the share at 100-200 MB/s that day). A Copy with `Verify::Size` ran at 166-171 MB/s from the HDD
(the disk is the limit). With `Verify::Hash` the same files ran at 97-98 MB/s, and a Move of eight files from NVMe
ran at 110-119 MB/s. The cause is the share, not the engine: it serves reads at 800-900 MB/s only for a file it has just
written and flushed, and about 230 MB/s otherwise, and while a write is streaming it serves reads at 16-22 MB/s with
any read size or queue depth (one 3.5 GiB file read back during a 150-200 MB/s write took 166 s; reading 64 MiB behind
a writer reached 77 MB/s and did not slow the writer).

Tried and not kept: a per-job finisher stage that took a flushed part file, read it back, renamed it and completed
the item while the large worker copied the next file (one or two finisher threads, a queue of one or two files).
The link stayed busy while it ran, but each readback then waited behind the writes: the hash copy ran at 101-109
MB/s (against 97-98 without it) and the move at 102-105 MB/s (against 110-119), with the last 3-4 files read back
alone at 230 MB/s after the last write. One large worker, so that each file is read back while nothing else writes,
gave 83 MB/s with `Verify::Hash` and 123 MB/s with `Verify::Size` (one run each). The readback stays inline on the large worker.

A session that reaches the share through a different network path can show robocopy copying 8 GiB in under a second
with almost no traffic on the NIC. Take speed measurements from a session whose NIC counters move by the size of the
file.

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
Pending ──(dest has the same size and mtime ±2 s)──▶ Skipped ("already at the destination")
Pending ──(dest exists, not ours)──▶ Conflict
Conflict ──(dest has the same size and mtime ±2 s, checked at the start of every pass)──▶ Skipped
Conflict ──Overwrite / KeepBoth / OverwriteIfNewer(newer)──▶ Copying
Conflict ──Skip / OverwriteIfNewer(not newer)──────────────▶ Skipped
Copying ──transient error──▶ Copying (job goes Waiting; resumes from the watermark)
Copying ──permanent error (after 3 attempts)──▶ Failed
any non-terminal ──job Cancelled──▶ unchanged (the job stops; .part files are removed)
```

Done, SourceDeleted, Skipped and Failed are terminal. `Retry failed` moves Failed items back to Pending.

### Files already at the destination

A file whose destination exists with the same size and a modified time within 2 s of the source's (FAT and SMB time
granularity; robocopy's default rule) is already copied. The item becomes Skipped with the reason "already at the
destination", is counted as done, and nothing is written. The rule applies to a Pending item before any write, in
Copy and Move jobs alike; a Move leaves the source of a Skipped item in place. Anything else that exists, including
the same size with a different time, stays a Conflict. The option is `skip_identical` (job option, default true;
setting for new jobs; `--no-skip-identical` per job), and a job stored without it reads as true.

The first step of every pass (daemon start, resume, a Waiting job that `Retry now` or a probe brought back) also
checks the job's Conflict items and moves those whose destination is identical by the same rule to Skipped, so
conflicts recorded before the rule existed clear without a decision. It runs beside the workers, stops at the first
destination error other than "not found", and skips items whose destination is gone. A job with `skip_identical` off
keeps its conflicts. The rule compares size and time only, so a job with `Verify::Hash` does not hash a file it skips.

## Writing a file

- **Small file** (size <= 8 MiB): `create_new` the final path, write it whole, set mtime, close (`sync_all` first for a
  Move). The journal records it only when it is Done, so a crash leaves it Pending and the prefix rule below redoes it. If `create_new`
  finds the path taken, read the destination: when its bytes are a prefix of the source (a copy xfer started before a
  crash, or an identical file), the item is ours and is rewritten with `truncate`; otherwise it is a Conflict. A small
  file is never written over anything that is not a prefix of itself, so nothing is lost.
- **Large file** (size > 8 MiB): write `<dir>/.<name>.xfer-<item id>` (hidden attribute set on Windows; `<name>` is the
  item's own name, so a KeepBoth decision keeps a finished part). Every 2 GiB
  or 30 s, flush the data (`sync_data` / `FlushFileBuffers`) and then persist `bytes_done`. The watermark is never
  ahead of durable data. On resume, a part file shorter than the watermark restarts the file at 0; a longer one is
  truncated to the watermark and continued. A restart at 0 on resume queues `bytes_done = 0` for the next journal commit,
  so a damaged part file does not leave a stale watermark ahead of what was rewritten. At the end: flush, set mtime, then rename into place without replacing
  (`MoveFileExW` without `MOVEFILE_REPLACE_EXISTING`, `renameat2(RENAME_NOREPLACE)` on Linux with a check-then-rename
  fallback where the filesystem rejects the flag, `renamex_np(RENAME_EXCL)` on macOS). With `Verify::Hash` the part file
  is hashed against the source before the rename (state Verifying), so a bad copy never appears under the final name.
  A taken name at that point is a Conflict; the finished part file stays until the decision. A name that is already
  taken when the file starts is a Conflict at once, unless it is xfer's own finished file from before a crash: the item
  was Copying or Verifying, the part file is gone, and size and mtime equal the item's (and, with Hash, the hashes
  agree).
- **Overwrite** always writes a part file and replaces the old file only after the new one is complete, small files
  included. The old file is intact until the moment of the rename.
- **KeepBoth** picks `name (2).ext`, `name (3).ext`, ... the first free name, and records it in `dest_rel`.
- **Directories** are created as needed. Directory mtimes are set after their contents finish (best effort). A
  folder that cannot be read during the scan becomes a Failed item with the reason.
- **Symlinks** (Unix sources) are recreated as symlinks; a destination that refuses them (SMB) makes the item Skipped
  with the reason. Symlinked directories are never followed. Windows junctions and other reparse points are Skipped
  with the reason.
- **Same volume, Move**: a plain rename, no data copied.
- **Same SMB share, Copy**: not special-cased yet. `CopyFileExW` (Windows) and `copy_file_range` (Linux) would let the
  server copy without sending the data over the network, but `CopyFileExW` cannot resume mid-file, so it would give up
  the watermark for the one case it helps. Both stay out until a measurement on a same-share copy shows a gain.
- **Names the destination cannot hold** (Windows reserved names and characters, a trailing dot or space, on a Windows or
  SMB destination) are Failed with the reason. Names are never changed silently. A destination name that differs from
  another only by case meets `create_new`'s collision and becomes a Conflict like any other.

## Moving

An item's source is deleted only after it reached Done, and for Move the default `Verify` is `Hash` (a Move never runs
 with `Size`). The destination is synced (`sync_all`) before the source is deleted. Done and the deletion are not one
 commit, so an item whose source is already gone but whose destination has the item's size and mtime is finished on
 resume instead of failed. Directories are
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
is checked when a job starts or resumes, every 2 s while it runs, and before every directory xfer creates (at most
every 500 ms; the root must still resolve to the recorded volume). A mismatch is Waiting(DestinationChanged); an I/O
error that follows an identity change is reported as DestinationChanged too. xfer never writes into a mount point
whose share is not mounted, and it never creates the destination root: directories are created one level at a time
below an ancestor it has verified, so a root that vanished surfaces as a missing path and the job waits.

## Scheduling

- A job scans its sources in a streaming walk and inserts items in batches of 10 000 per transaction. Copying starts
  with the first batch. `scan_done` flips when the walk ends; totals grow until then.
- Per job: 32 workers for small files, 2 for large files (sequential writes to spinning disks lose to seeks beyond
  that). Both counts are settings.
- One running job per destination identity; others to the same destination stay Queued. Jobs to different
  destinations run side by side. `Start now` runs a queued job alongside.
- A global bandwidth limit (setting, off by default) is a token bucket shared by every worker.
- While any job is Running, the daemon holds a sleep inhibitor: `SetThreadExecutionState(ES_CONTINUOUS |
  ES_SYSTEM_REQUIRED)` from a dedicated thread on Windows, `caffeinate -i -w <daemon pid>` (the same
  PreventUserIdleSystemSleep assertion, held by a child process) on macOS, and `systemd-inhibit --what=sleep` around a
  shell loop that ends with the daemon (a child process) on Linux.
- A pass is the unit of work: it scans (when the scan is unfinished), reads pending items from the journal in id
  order, and runs them on the worker pools. A Waiting, Paused or restarted job starts a new pass from the journal.
  Folders and symlinks go through the small-file pool, in any order, because every file ensures its parent folder.
  A job whose remaining items are all conflicts stays Running and idle until they are decided.
- Pause: workers finish their current chunk, checkpoint, stop. A paused job survives a restart as Paused.
- Cancel: workers stop, part files of this job are removed, items already Done stay. Moves never undo a deletion.

## Journal

SQLite (bundled `rusqlite`), WAL, `synchronous=NORMAL`, at `<data dir>/journal.db` (`%LOCALAPPDATA%\xfer`,
`~/Library/Application Support/xfer`, `$XDG_DATA_HOME/xfer`, or `XFER_DATA_DIR`). With `NORMAL`, a power loss can drop the last commits:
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
CREATE UNIQUE INDEX items_rel ON items (job_id, root_idx, rel);   -- a rescan after a restart inserts nothing twice
CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
```

Paths are stored as bytes: the raw `OsStr` bytes on Unix, and on Windows the UTF-16 units as little-endian bytes, so
ill-formed names round-trip. Item state changes are batched and committed every 100 ms by one writer thread; job
counters are updated in the same transaction. Nothing outside `crates/xfer-core/src/journal.rs` runs SQL.

## Verification

- **Runtime invariants** (`crates/xfer-core/src/invariant.rs`): `check_invariant!(cond, "code", ...)` runs in debug and
  release builds, never panics, and writes `INVARIANT_VIOLATION {"code", "at", "detail"}` to the daemon log. It guards
  the journal's progress deltas, watermark and resume order, the worker's item states, the
  engine's one-pass-per-job rule, and the finished-job counters.
- **Simulation** (`cargo run -q -p xfer-core --example xfer_sim`): the real engine over seeded trees with pause,
  cancel, crash with damaged part files, resume, and every conflict policy. A failure prints `--seed <S>`. `golden`
  decodes and round-trips `crates/xfer-core/golden/resume_journal.json` through the journal; `diff` compares a copy
  with an independent walk and hash of the source.
- **State machine** (`specs/transfer_resume.qnt`): job, item, watermark and overwrite-decision rules with the
  invariants `noSilentDataLoss`, `noUnpromptedOverwrite`, `idempotentResume`, `completedMatchesSource`,
  `watermarkDurable` and `boundsInv`. Check with
  `quint typecheck` and `quint run --max-samples=2000 --max-steps=80 --invariant=safetyInv specs/transfer_resume.qnt`.
