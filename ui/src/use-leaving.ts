import { useEffect, useState } from 'react';

export interface Listed<T> {
    item: T;
    leaving: boolean;
}

const prefersReducedMotion = (): boolean =>
    window.matchMedia('(prefers-reduced-motion: reduce)').matches;

/**
 * Keeps an item that left `items` in the list for `ms` with `leaving` set, so
 * its row can animate out before it is gone. `items` must keep its identity
 * between renders that change nothing.
 */
export function useLeaving<T extends { id: number }>(
    items: T[],
    compare: (a: T, b: T) => number,
    ms: number,
): Listed<T>[] {
    const [previous, setPrevious] = useState(items);
    const [leaving, setLeaving] = useState<ReadonlyMap<number, T>>(new Map());

    if (items !== previous) {
        setPrevious(items);

        const present = new Set(items.map((item) => item.id));
        const next = new Map([...leaving].filter(([id]) => !present.has(id)));

        if (!prefersReducedMotion()) {
            for (const item of previous) {
                if (!present.has(item.id)) {
                    next.set(item.id, item);
                }
            }
        }

        setLeaving(next);
    }

    useEffect(() => {
        if (leaving.size === 0) {
            return;
        }

        const timer = window.setTimeout(() => setLeaving(new Map()), ms);

        return () => window.clearTimeout(timer);
    }, [leaving, ms]);

    const present = new Set(items.map((item) => item.id));

    return [
        ...items.map((item) => ({ item, leaving: false })),
        ...[...leaving.values()]
            .filter((item) => !present.has(item.id))
            .map((item) => ({ item, leaving: true })),
    ].sort((a, b) => compare(a.item, b.item));
}
