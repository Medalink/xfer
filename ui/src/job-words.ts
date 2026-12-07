import { formatDuration, plural } from './format';
import type { JobState, JobSummary, WaitReason } from './protocol';

export type StateTone = 'success' | 'danger' | 'warning' | 'pending';

const RETRY_PREFIX: Record<WaitReason['type'], string> = {
    destination_unreachable: 'Waiting for the destination',
    source_unreachable: 'Waiting for the source',
    destination_changed:
        'The destination is not the disk or share the transfer started on',
    disk_full: 'The destination is full',
};

function retryText(state: Extract<JobState, { type: 'waiting' }>, now: number) {
    const seconds = Math.max(0, Math.ceil((state.retryAt - now) / 1000));

    return seconds > 0
        ? `retrying in ${formatDuration(seconds)}`
        : 'retrying now';
}

export function needsDecision(job: JobSummary): boolean {
    return (
        job.state.type === 'running' &&
        job.scanDone &&
        job.conflicts > 0 &&
        job.active.length === 0 &&
        job.filesDone + job.filesFailed + job.conflicts >= job.filesTotal
    );
}

/** The job's state for a person: what it is doing, and what it is waiting for. */
export function stateWords(job: JobSummary, now: number): string {
    const { state } = job;
    const verb = job.kind.type === 'move' ? 'Moving' : 'Copying';

    switch (state.type) {
        case 'queued':
            return 'Queued, waiting for the destination to be free';
        case 'running':
            if (needsDecision(job)) {
                return `Waiting on ${plural(job.conflicts, 'conflict', 'conflicts')}`;
            }

            return job.scanDone
                ? verb
                : `${verb} while scanning, ${plural(job.filesTotal, 'file', 'files')} found so far`;
        case 'paused':
            return 'Paused';
        case 'waiting':
            return `${RETRY_PREFIX[state.reason.type]}, ${retryText(state, now)}`;
        case 'done':
            return 'Done';
        case 'done_with_errors':
            return `Done, ${plural(job.filesFailed, 'file', 'files')} failed`;
        case 'cancelled':
            return 'Cancelled';
    }
}

export function stateTone(state: JobState): StateTone | null {
    switch (state.type) {
        case 'done':
            return 'success';
        case 'done_with_errors':
            return 'danger';
        case 'waiting':
            return 'warning';
        case 'queued':
            return 'pending';
        default:
            return null;
    }
}

export function isFinished(state: JobState): boolean {
    return (
        state.type === 'done' ||
        state.type === 'done_with_errors' ||
        state.type === 'cancelled'
    );
}

export type JobAction =
    | 'pause'
    | 'resume'
    | 'cancel'
    | 'retry_now'
    | 'start_now'
    | 'retry_failed'
    | 'remove';

export function chartShowsFor(job: JobSummary, hasHistory: boolean): boolean {
    switch (job.state.type) {
        case 'running':
            return true;
        case 'paused':
        case 'waiting':
            return hasHistory;
        default:
            return false;
    }
}

/** Whether the job can still act on a decision about a conflict: not once it is finished or cancelled. */
export function acceptsDecisions(job: JobSummary): boolean {
    return job.conflicts > 0 && !isFinished(job.state);
}

/** The actions a row offers, in display order. Pause and Resume move to the chart's header while it is shown. */
export function actionsFor(job: JobSummary, chartShown: boolean): JobAction[] {
    const actions: JobAction[] = [];

    switch (job.state.type) {
        case 'queued':
            actions.push('start_now', 'cancel');
            break;
        case 'running':
            actions.push('pause', 'cancel');
            break;
        case 'paused':
            actions.push('resume', 'cancel');
            break;
        case 'waiting':
            actions.push('retry_now', 'pause', 'cancel');
            break;
        case 'done':
        case 'done_with_errors':
        case 'cancelled':
            actions.push('remove');
            break;
    }

    if (job.filesFailed > 0 && job.state.type === 'done_with_errors') {
        actions.unshift('retry_failed');
    }

    return chartShown
        ? actions.filter((action) => action !== 'pause' && action !== 'resume')
        : actions;
}

export function canPause(job: JobSummary): boolean {
    return job.state.type === 'running' || job.state.type === 'waiting';
}

export function canResume(job: JobSummary): boolean {
    return job.state.type === 'paused';
}
