import type {
    ItemView,
    JobState,
    JobSummary,
    Reply,
    Settings,
    XferEvent,
} from '../protocol';

type Raw = Record<string, unknown>;

function tagged(value: unknown): { type: string } & Raw {
    if (typeof value === 'string') {
        return { type: value };
    }

    return value as { type: string } & Raw;
}

function state(value: unknown): JobState {
    const raw = tagged(value);

    if (raw.type !== 'waiting') {
        return raw as JobState;
    }

    return {
        type: 'waiting',
        reason: tagged(raw.reason) as never,
        since: Number(raw.since),
        retryAt: Number(raw.retryAt ?? raw.retry_at),
    };
}

export function decodeJob(value: JobSummary): JobSummary {
    return {
        ...value,
        kind: tagged(value.kind) as never,
        state: state(value.state),
    };
}

export function decodeItem(value: ItemView): ItemView {
    return {
        ...value,
        kind: tagged(value.kind) as never,
        state: tagged(value.state) as never,
    };
}

function decodeSettings(value: Settings): Settings {
    return { ...value, verifyCopies: tagged(value.verifyCopies) as never };
}

export function decodeReply(value: unknown): Reply {
    const reply = tagged(value) as unknown as Reply;

    switch (reply.type) {
        case 'jobs':
            return { ...reply, jobs: reply.jobs.map(decodeJob) };
        case 'items':
            return { ...reply, items: reply.items.map(decodeItem) };
        case 'settings':
            return { ...reply, settings: decodeSettings(reply.settings) };
        default:
            return reply;
    }
}

export function decodeEvent(value: unknown): XferEvent {
    const event = tagged(value) as unknown as XferEvent;

    switch (event.type) {
        case 'job':
            return { ...event, job: decodeJob(event.job) };
        case 'conflict':
            return { ...event, item: decodeItem(event.item) };
        case 'settings':
            return { ...event, settings: decodeSettings(event.settings) };
        default:
            return event;
    }
}
