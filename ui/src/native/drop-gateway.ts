import { getCurrentWebview } from '@tauri-apps/api/webview';

import type { DropGateway, DroppedPaths, Unsubscribe } from '../ports';
import { subscribe } from './tauri';

function onWebviewDrop(
    listener: Parameters<DropGateway['onDrop']>[0],
): Unsubscribe {
    let stopped = false;
    let stop: (() => void) | null = null;

    try {
        getCurrentWebview()
            .onDragDropEvent(({ payload }) => {
                if (payload.type === 'drop') {
                    listener({
                        type: 'paths',
                        paths: payload.paths,
                        kind: null,
                    });
                } else if (payload.type === 'leave') {
                    listener({ type: 'leave' });
                } else {
                    listener({ type: 'over' });
                }
            })
            .then(
                (unlisten) => {
                    if (stopped) {
                        unlisten();
                    } else {
                        stop = unlisten;
                    }
                },
                () => undefined,
            );
    } catch {
        return () => undefined;
    }

    return () => {
        stopped = true;
        stop?.();
    };
}

export const tauriDropGateway: DropGateway = {
    onDrop(listener) {
        const stopDrag = onWebviewDrop(listener);
        const stopOpen = subscribe<DroppedPaths>(
            'xfer-open-paths',
            ({ paths, kind }) => listener({ type: 'paths', paths, kind }),
        );

        return () => {
            stopDrag();
            stopOpen();
        };
    },
};
