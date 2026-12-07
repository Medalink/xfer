import { useEffect, useState, type ReactNode } from 'react';

import { motionMs, reducedMotion } from '../motion';

interface Frame {
    id: string;
    node: ReactNode;
}

interface SwapProps {
    id: string;
    children: ReactNode;
    align?: 'start' | 'end';
}

export function Swap({ id, children, align = 'start' }: SwapProps) {
    const [shown, setShown] = useState<Frame>({ id, node: children });
    const [leaving, setLeaving] = useState<Frame | null>(null);

    if (shown.id !== id) {
        setLeaving(reducedMotion() ? null : shown);
        setShown({ id, node: children });
    }

    useEffect(() => {
        if (leaving === null) {
            return;
        }

        const timer = window.setTimeout(
            () => setLeaving(null),
            motionMs('--sd-motion-fast'),
        );

        return () => window.clearTimeout(timer);
    }, [leaving]);

    return (
        <span className="swap" data-align={align}>
            {leaving !== null && (
                <span key={leaving.id} className="swap-out" aria-hidden inert>
                    {leaving.node}
                </span>
            )}
            <span
                key={id}
                className="swap-in"
                data-fresh={leaving === null ? undefined : ''}
            >
                {children}
            </span>
        </span>
    );
}
