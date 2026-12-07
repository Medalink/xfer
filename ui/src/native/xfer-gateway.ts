import type { XferGateway } from '../ports';
import type { Command, Reply } from '../protocol';
import { decodeEvent, decodeReply } from './decode';
import { encodeCommand } from './encode';
import { call, subscribe } from './tauri';

async function request(cmd: Command): Promise<Reply> {
    return decodeReply(
        await call<unknown>('xfer_request', { cmd: encodeCommand(cmd) }),
    );
}

async function expect<T extends Reply['type']>(
    cmd: Command,
    type: T,
): Promise<Extract<Reply, { type: T }>> {
    const reply = await request(cmd);

    if (reply.type !== type) {
        throw new Error(`Unexpected reply "${reply.type}" to "${cmd.type}"`);
    }

    return reply as Extract<Reply, { type: T }>;
}

async function send(cmd: Command): Promise<void> {
    await request(cmd);
}

export const tauriXferGateway: XferGateway = {
    async listJobs() {
        return (await expect({ type: 'list_jobs' }, 'jobs')).jobs;
    },
    async items(job, filter, offset, limit) {
        const { items, total } = await expect(
            { type: 'items', job, filter, offset, limit },
            'items',
        );

        return { items, total };
    },
    async addJob(add) {
        return (await expect({ type: 'add_job', ...add }, 'job_added')).job;
    },
    pause: (job) => send({ type: 'pause', job }),
    resume: (job) => send({ type: 'resume', job }),
    retryNow: (job) => send({ type: 'retry_now', job }),
    startNow: (job) => send({ type: 'start_now', job }),
    cancel: (job) => send({ type: 'cancel', job }),
    retryFailed: (job) => send({ type: 'retry_failed', job }),
    remove: (job) => send({ type: 'remove', job }),
    pauseAll: () => send({ type: 'pause_all' }),
    resumeAll: () => send({ type: 'resume_all' }),
    resolve: (job, target, decision) =>
        send({ type: 'resolve', job, target, decision }),
    async getSettings() {
        return (await expect({ type: 'get_settings' }, 'settings')).settings;
    },
    setSettings: (settings) => send({ type: 'set_settings', settings }),
    onEvent(listener) {
        return subscribe<unknown>('xfer-event', (payload) =>
            listener(decodeEvent(payload)),
        );
    },
    onConnection(listener) {
        return subscribe<{ connected: boolean }>('xfer-connection', (payload) =>
            listener(payload.connected),
        );
    },
};
