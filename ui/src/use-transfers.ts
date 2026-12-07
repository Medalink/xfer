import {
    useCallback,
    useEffect,
    useMemo,
    useReducer,
    useRef,
    useState,
} from 'react';

import { JobHistory } from './io-history';
import { needsDecision } from './job-words';
import type { XferGateway } from './ports';
import type { ItemView, JobId, JobSummary } from './protocol';

const RECONNECT_MS = 2000;

interface State {
    connected: boolean;
    jobs: ReadonlyMap<JobId, JobSummary>;
}

type Action =
    | { type: 'connected'; connected: boolean }
    | { type: 'loaded'; jobs: JobSummary[] }
    | { type: 'job'; job: JobSummary }
    | { type: 'removed'; job: JobId };

function reduce(state: State, action: Action): State {
    switch (action.type) {
        case 'connected':
            return state.connected === action.connected
                ? state
                : { ...state, connected: action.connected };
        case 'loaded':
            return {
                connected: true,
                jobs: new Map(action.jobs.map((job) => [job.id, job])),
            };
        case 'job':
            return {
                ...state,
                jobs: new Map(state.jobs).set(action.job.id, action.job),
            };
        case 'removed': {
            const jobs = new Map(state.jobs);

            jobs.delete(action.job);

            return { ...state, jobs };
        }
    }
}

export interface ConflictArrival {
    job: JobId;
    item: ItemView;
}

export interface Transfers {
    connected: boolean;
    /** Newest first. */
    jobs: JobSummary[];
    history: JobHistory;
}

/**
 * Keeps the job list in step with the service: loads it whenever the
 * connection comes up, applies pushed events, and keeps trying to connect
 * while the service is not there.
 */
export function useTransfers(
    xfer: XferGateway,
    onConflict: (arrival: ConflictArrival) => void,
): Transfers {
    const [state, dispatch] = useReducer(reduce, {
        connected: false,
        jobs: new Map(),
    });
    const [history] = useState(() => new JobHistory());
    const conflictRef = useRef(onConflict);

    useEffect(() => {
        conflictRef.current = onConflict;
    }, [onConflict]);

    const load = useCallback(async (): Promise<void> => {
        try {
            const jobs = await xfer.listJobs();

            for (const job of jobs) {
                history.record(job, needsDecision(job));
            }

            dispatch({ type: 'loaded', jobs });
        } catch {
            dispatch({ type: 'connected', connected: false });
        }
    }, [xfer, history]);

    useEffect(() => {
        const stopEvents = xfer.onEvent((event) => {
            if (event.type === 'job') {
                history.record(event.job, needsDecision(event.job));
                dispatch({ type: 'job', job: event.job });
            } else if (event.type === 'job_removed') {
                history.forget(event.job);
                dispatch({ type: 'removed', job: event.job });
            } else if (event.type === 'conflict') {
                conflictRef.current({ job: event.job, item: event.item });
            }
        });
        const stopConnection = xfer.onConnection((connected) => {
            if (connected) {
                void load();
            } else {
                dispatch({ type: 'connected', connected: false });
            }
        });

        void load();

        return () => {
            stopEvents();
            stopConnection();
        };
    }, [xfer, load, history]);

    const { connected } = state;

    useEffect(() => {
        if (connected) {
            return;
        }

        const timer = window.setInterval(() => void load(), RECONNECT_MS);

        return () => window.clearInterval(timer);
    }, [connected, load]);

    const jobs = useMemo(
        () =>
            [...state.jobs.values()].sort(
                (a, b) => b.createdAt - a.createdAt || b.id - a.id,
            ),
        [state.jobs],
    );

    return { connected, jobs, history };
}
