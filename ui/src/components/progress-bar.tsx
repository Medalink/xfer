import { useEffect, useLayoutEffect, useRef } from 'react';

import { percent } from '../format';
import { motionMs } from '../motion';

interface ProgressBarProps {
    label: string;
    done: number;
    total: number;
    tone?: 'success' | 'danger' | 'warning' | undefined;
    unknown?: boolean | undefined;
    thin?: boolean | undefined;
}

const SETTLED = 0.01;

export function ProgressBar({
    label,
    done,
    total,
    tone,
    unknown = false,
    thin = false,
}: ProgressBarProps) {
    const track = useRef<HTMLDivElement>(null);
    const shown = useRef(percent(done, total));
    const frame = useRef(0);
    const target = percent(done, total);

    useLayoutEffect(() => {
        track.current?.style.setProperty('--value', String(shown.current));
    }, []);

    useEffect(() => {
        const element = track.current;

        if (element === null) {
            return;
        }

        const paint = (value: number): void => {
            shown.current = value;
            element.style.setProperty('--value', String(value));
        };

        const glide = motionMs('--sd-motion-move');

        if (target < shown.current || glide === 0) {
            window.cancelAnimationFrame(frame.current);
            paint(target);

            return;
        }

        let last = performance.now();

        const step = (now: number): void => {
            const gap = target - shown.current;

            if (gap < SETTLED) {
                paint(target);

                return;
            }

            const elapsed = Math.min(now - last, 64);

            last = now;
            paint(shown.current + gap * (1 - Math.exp(-elapsed / glide)));
            frame.current = window.requestAnimationFrame(step);
        };

        window.cancelAnimationFrame(frame.current);
        frame.current = window.requestAnimationFrame(step);

        return () => window.cancelAnimationFrame(frame.current);
    }, [target]);

    return (
        <div
            ref={track}
            className="sd-progress job-track"
            data-thin={thin ? '' : undefined}
            data-tone={tone}
            data-state={unknown ? 'indeterminate' : undefined}
            role="progressbar"
            aria-label={label}
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={unknown ? undefined : Math.round(target)}
        />
    );
}
