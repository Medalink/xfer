import type {
    Decision,
    HookStatus,
    ItemFilter,
    ItemView,
    JobId,
    JobKind,
    JobOptions,
    JobSummary,
    ResolveTarget,
    Settings,
    UpdateOffer,
    UpdateTrack,
    XferEvent,
    AppInfo,
} from '../protocol';

/** Stops a subscription. */
export type Unsubscribe = () => void;

export interface AddJobRequest {
    kind: JobKind;
    sources: string[];
    dest: string;
    options: JobOptions | null;
}

export interface ItemPage {
    items: ItemView[];
    total: number;
}

/** The transfer service, reached through Rust. Every call rejects with an `Error` carrying the service's message. */
export interface XferGateway {
    listJobs(): Promise<JobSummary[]>;
    items(
        job: JobId,
        filter: ItemFilter,
        offset: number,
        limit: number,
    ): Promise<ItemPage>;
    addJob(request: AddJobRequest): Promise<JobId>;
    pause(job: JobId): Promise<void>;
    resume(job: JobId): Promise<void>;
    retryNow(job: JobId): Promise<void>;
    startNow(job: JobId): Promise<void>;
    cancel(job: JobId): Promise<void>;
    retryFailed(job: JobId): Promise<void>;
    remove(job: JobId): Promise<void>;
    pauseAll(): Promise<void>;
    resumeAll(): Promise<void>;
    resolve(
        job: JobId,
        target: ResolveTarget,
        decision: Decision,
    ): Promise<void>;
    getSettings(): Promise<Settings>;
    setSettings(settings: Settings): Promise<void>;
    onEvent(listener: (event: XferEvent) => void): Unsubscribe;
    /** Whether the app is connected to the transfer service. */
    onConnection(listener: (connected: boolean) => void): Unsubscribe;
}

/** What the webview hears about paths: files dragged over the window, dropped on it, or sent by another launch. */
export type TransferKind = 'copy' | 'move';

export interface DroppedPaths {
    paths: string[];
    kind: TransferKind | null;
}

export type DropEvent =
    { type: 'over' } | { type: 'leave' } | ({ type: 'paths' } & DroppedPaths);

export interface DropGateway {
    onDrop(listener: (event: DropEvent) => void): Unsubscribe;
}

export interface DestinationGateway {
    pickFolder(): Promise<string | null>;
    recent(): Promise<string[]>;
    remember(path: string): Promise<void>;
}

export interface IntegrationGateway {
    status(): Promise<HookStatus[]>;
    install(): Promise<void>;
    uninstall(): Promise<void>;
}

export interface UpdateGateway {
    info(): Promise<AppInfo>;
    setTrack(track: UpdateTrack): Promise<void>;
    /** The update on the chosen track, or null when this build is current. */
    check(): Promise<UpdateOffer | null>;
    /** Installs the offered update and restarts; on success the app is gone before it resolves. */
    install(): Promise<void>;
}

export interface Ports {
    xfer: XferGateway;
    drops: DropGateway;
    destinations: DestinationGateway;
    integration: IntegrationGateway;
    updates: UpdateGateway;
}
