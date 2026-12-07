import { useLayoutEffect, useRef, type RefObject } from 'react';

import { motionEase, motionMs } from './motion';

/**
 * Slides the children of `list` (each carrying `data-flip`) from where they
 * were to where they are when `order` changes, so a row entering or leaving
 * moves its neighbours instead of jumping them.
 */
export function useFlip(list: RefObject<HTMLElement | null>, order: string) {
    const tops = useRef(new Map<string, number>());
    const lastOrder = useRef(order);

    useLayoutEffect(() => {
        const root = list.current;

        if (root === null) {
            return;
        }

        const reordered = lastOrder.current !== order;
        const next = new Map<string, number>();
        const ms = motionMs('--sd-motion-move');
        const easing = motionEase('--sd-ease-move');

        lastOrder.current = order;

        for (const child of root.children) {
            if (!(child instanceof HTMLElement) || !child.dataset.flip) {
                continue;
            }

            const top = child.offsetTop;
            const before = tops.current.get(child.dataset.flip);

            next.set(child.dataset.flip, top);

            if (reordered && before !== undefined && ms > 0 && before !== top) {
                child.animate(
                    [
                        { transform: `translateY(${before - top}px)` },
                        { transform: 'translateY(0)' },
                    ],
                    { duration: ms, easing },
                );
            }
        }

        tops.current = next;
    });
}
