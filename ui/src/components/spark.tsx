import { useEffect, useRef } from 'react';
import { drawSpark } from 'signal-design/js';

const MAX_POINTS = 48;

/** Averages `values` into at most `MAX_POINTS` evenly sized steps. */
export function condense(values: readonly number[]): number[] {
    if (values.length <= MAX_POINTS) {
        return [...values];
    }

    const size = values.length / MAX_POINTS;

    return Array.from({ length: MAX_POINTS }, (_, step) => {
        const from = Math.floor(step * size);
        const to = Math.max(from + 1, Math.floor((step + 1) * size));
        const part = values.slice(from, to);

        return part.reduce((sum, value) => sum + value, 0) / part.length;
    });
}

interface SparkProps {
    values: readonly number[];
    label: string;
    tone?: 'success' | 'warning' | 'danger' | undefined;
}

export function Spark({ values, label, tone }: SparkProps) {
    const element = useRef<HTMLSpanElement>(null);
    const text = condense(values)
        .map((value) => Number(value.toPrecision(4)))
        .join(' ');

    useEffect(() => {
        const span = element.current;

        if (span === null) {
            return;
        }

        if (text.includes(' ')) {
            drawSpark(span);
        } else {
            span.replaceChildren();
        }
    }, [text]);

    return (
        <span
            ref={element}
            className="sd-spark job-spark"
            data-tone={tone}
            data-values={text}
            role="img"
            aria-label={label}
        />
    );
}
