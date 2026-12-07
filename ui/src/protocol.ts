/**
 * Hand-written mirror of the daemon protocol in `docs/spec/ipc.md`. Enums are
 * `{ type: "snake_case" }` objects, structs are camelCase, ids are numbers and
 * paths are strings. The daemon sends and takes enums without data as bare
 * strings; `native/decode.ts` and `native/encode.ts` translate. Change it in
 * the same commit as the Rust types.
 */

export type JobId = number;
export type ItemId = number;

export type JobKind = { type: 'copy' } | { type: 'move' };

export type WaitReason =
    | { type: 'destination_unreachable' }
    | { type: 'source_unreachable' }
    | { type: 'destination_changed' }
    | { type: 'disk_full' };

export type JobState =
    | { type: 'queued' }
    | { type: 'running' }
    | { type: 'paused' }
    | {
          type: 'waiting';
          reason: WaitReason;
          since: number;
          retryAt: number;
      }
    | { type: 'done' }
    | { type: 'done_with_errors' }
    | { type: 'cancelled' };

export type ItemKind = { type: 'file' } | { type: 'dir' } | { type: 'symlink' };

export type ItemState =
    | { type: 'pending' }
    | { type: 'copying' }
    | { type: 'conflict' }
    | { type: 'verifying' }
    | { type: 'done' }
    | { type: 'source_deleted' }
    | { type: 'skipped' }
    | { type: 'failed' };

export type Decision =
    | { type: 'overwrite' }
    | { type: 'skip' }
    | { type: 'keep_both' }
    | { type: 'overwrite_if_newer' };

export type Verify = { type: 'size' } | { type: 'hash' };

export type ItemFilter =
    | { type: 'all' }
    | { type: 'conflicts' }
    | { type: 'failed' }
    | { type: 'active' };

export type ResolveTarget =
    { type: 'item'; item: ItemId } | { type: 'all_conflicts' };

export interface JobOptions {
    verify: Verify;
    onConflict: Decision | null;
}

export interface Settings {
    smallWorkers: number;
    largeWorkers: number;
    bandwidthLimit: number | null;
    verifyCopies: Verify;
    notifyOnFinish: boolean;
}

export interface ActiveFile {
    item: ItemId;
    name: string;
    size: number;
    done: number;
}

export interface JobSummary {
    id: JobId;
    kind: JobKind;
    sources: string[];
    dest: string;
    state: JobState;
    scanDone: boolean;
    filesTotal: number;
    bytesTotal: number;
    filesDone: number;
    bytesDone: number;
    filesFailed: number;
    conflicts: number;
    rate: number;
    etaSecs: number | null;
    io: IoSample | null;
    active: ActiveFile[];
    createdAt: number;
    finishedAt: number | null;
}

export interface IoSample {
    at: number;
    readBytesPerSec: number;
    writeBytesPerSec: number;
    readMs: Latency | null;
    writeMs: Latency | null;
}

export interface Latency {
    avgMs: number;
    minMs: number;
    maxMs: number;
}

export interface Existing {
    size: number;
    mtime: number;
}

export interface ItemView {
    id: ItemId;
    rel: string;
    kind: ItemKind;
    size: number;
    state: ItemState;
    error: string | null;
    existing: Existing | null;
    srcMtime: number;
}

/** The commands the webview sends; `Hello`, `Subscribe` and `Shutdown` belong to the Rust side. */
export type Command =
    | {
          type: 'add_job';
          kind: JobKind;
          sources: string[];
          dest: string;
          options: JobOptions | null;
      }
    | { type: 'pause'; job: JobId }
    | { type: 'resume'; job: JobId }
    | { type: 'retry_now'; job: JobId }
    | { type: 'start_now'; job: JobId }
    | { type: 'cancel'; job: JobId }
    | { type: 'retry_failed'; job: JobId }
    | { type: 'remove'; job: JobId }
    | { type: 'pause_all' }
    | { type: 'resume_all' }
    | { type: 'list_jobs' }
    | {
          type: 'items';
          job: JobId;
          filter: ItemFilter;
          offset: number;
          limit: number;
      }
    | { type: 'resolve'; job: JobId; target: ResolveTarget; decision: Decision }
    | { type: 'get_settings' }
    | { type: 'set_settings'; settings: Settings };

export type Reply =
    | { type: 'hello'; version: string }
    | { type: 'job_added'; job: JobId }
    | { type: 'jobs'; jobs: JobSummary[] }
    | { type: 'items'; items: ItemView[]; total: number }
    | { type: 'settings'; settings: Settings }
    | { type: 'done' };

export type XferEvent =
    | { type: 'job'; job: JobSummary }
    | { type: 'job_removed'; job: JobId }
    | { type: 'conflict'; job: JobId; item: ItemView }
    | { type: 'settings'; settings: Settings };

export interface HookStatus {
    name: string;
    installed: boolean;
    detail: string;
}

export type UpdateTrack = 'release' | 'beta';

export interface AppInfo {
    version: string;
    track: UpdateTrack;
}

export interface UpdateOffer {
    version: string;
    notes: string;
}
