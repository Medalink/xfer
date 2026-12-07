import { useEffect, useState } from 'react';

import { motionMs, type MotionToken } from './motion';

/** Stays true for the length of `token` after `open` turns false, so a layer can finish leaving. */
export function useHeld(open: boolean, token: MotionToken): boolean {
    const [held, setHeld] = useState(open);
    const [previous, setPrevious] = useState(open);

    if (open !== previous) {
        setPrevious(open);

        if (open) {
            setHeld(true);
        }
    }

    useEffect(() => {
        if (open || !held) {
            return;
        }

        const timer = window.setTimeout(() => setHeld(false), motionMs(token));

        return () => window.clearTimeout(timer);
    }, [open, held, token]);

    return open || held;
}

/** The latest non-null value, so a layer keeps its content while it fades out after `value` turns null. */
export function useLatest<T>(value: T | null): T | null {
    const [latest, setLatest] = useState(value);

    if (value !== null && value !== latest) {
        setLatest(value);
    }

    return value ?? latest;
}
