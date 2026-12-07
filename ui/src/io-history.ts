import type { JobId, JobSummary, Latency } from './protocol';

export const HISTORY_MS = 5 * 60 * 1000;

export interface IoPoint {
    gap: false;
    at: number;
    readBytesPerSec: number;
    writeBytesPerSec: number;
    readMs: Latency | null;
    writeMs: Latency | null;
    rate: number;
    bytesDone: number;
    etaSecs: number | null;
}

export interface Gap {
    gap: true;
    at: number;
}

export type HistorySample = IoPoint | Gap;

export function isPoint(sample: HistorySample): sample is IoPoint {
    return !sample.gap;
}

/** The last five minutes of every job's one-second samples, kept while the window is open. */
export class JobHistory {
    private readonly jobs = new Map<JobId, readonly HistorySample[]>();
    private readonly listeners = new Set<() => void>();

    samples(job: JobId): readonly HistorySample[] {
        return this.jobs.get(job) ?? NONE;
    }

    subscribe = (listener: () => void): (() => void) => {
        this.listeners.add(listener);

        return () => this.listeners.delete(listener);
    };

    /** Adds the job's newest I/O sample, or marks a gap while the job is not moving data. */
    record(job: JobSummary, idle: boolean, now = Date.now()): void {
        const samples = this.samples(job.id);
        const last = samples.at(-1);

        if (job.io === null || idle) {
            if (last !== undefined && !last.gap) {
                this.set(job.id, [...samples, { gap: true, at: now }], now);
            }

            return;
        }

        if (last !== undefined && last.at >= job.io.at) {
            return;
        }

        const point: IoPoint = {
            gap: false,
            at: job.io.at,
            readBytesPerSec: job.io.readBytesPerSec,
            writeBytesPerSec: job.io.writeBytesPerSec,
            readMs: job.io.readMs,
            writeMs: job.io.writeMs,
            rate: job.rate,
            bytesDone: job.bytesDone,
            etaSecs: job.etaSecs,
        };

        this.set(job.id, [...samples, point], now);
    }

    forget(job: JobId): void {
        if (this.jobs.delete(job)) {
            this.notify();
        }
    }

    private set(
        job: JobId,
        samples: readonly HistorySample[],
        now: number,
    ): void {
        const from = now - HISTORY_MS;
        const first = samples.findIndex((sample) => sample.at >= from);

        this.jobs.set(job, first <= 0 ? samples : samples.slice(first));
        this.notify();
    }

    private notify(): void {
        for (const listener of this.listeners) {
            listener();
        }
    }
}

const NONE: readonly HistorySample[] = [];
