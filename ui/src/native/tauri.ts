import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

import type { Unsubscribe } from '../ports';

/** `invoke` rejects with the message string Rust sent; callers expect an `Error`. */
export async function call<T>(
    command: string,
    args?: Record<string, unknown>,
): Promise<T> {
    try {
        return await invoke<T>(command, args);
    } catch (cause) {
        throw cause instanceof Error ? cause : new Error(String(cause));
    }
}

/** Subscribes to a Tauri event; outside Tauri (a plain browser) it subscribes to nothing. */
export function subscribe<T>(
    event: string,
    listener: (payload: T) => void,
): Unsubscribe {
    let stopped = false;
    let stop: (() => void) | null = null;

    listen<T>(event, (message) => listener(message.payload)).then(
        (unlisten) => {
            if (stopped) {
                unlisten();
            } else {
                stop = unlisten;
            }
        },
        () => undefined,
    );

    return () => {
        stopped = true;
        stop?.();
    };
}
