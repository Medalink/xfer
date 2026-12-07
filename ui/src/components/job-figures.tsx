import type { ReactNode } from 'react';

import {
    formatCount,
    formatDuration,
    formatBytes,
    splitBytes,
} from '../format';
import { isPoint, type HistorySample, type IoPoint } from '../io-history';
import type { JobSummary } from '../protocol';
import { Spark } from './spark';

type Tone = 'success' | 'warning' | 'danger';

interface FiguresProps {
    job: JobSummary;
    samples: readonly HistorySample[];
    moving: boolean;
    tone: Tone | undefined;
}

interface FigureProps {
    value: ReactNode;
    unit?: ReactNode;
    label: string;
    spark?: ReactNode;
    tone?: 'danger' | undefined;
}

const RISING_BY = 1.1;
const SPAN = 3;

function Figure({ value, unit, label, spark, tone }: FigureProps) {
    return (
        <div className="sd-stat job-figure" data-tone={tone}>
            <span className="sd-stat-value">
                {value}
                {unit !== undefined && <small> {unit}</small>}
            </span>
            <span className="sd-stat-label">{label}</span>
            {spark}
        </div>
    );
}

function average(values: readonly number[]): number {
    return values.reduce((sum, value) => sum + value, 0) / values.length;
}

/** Rising when the newest few rates average above the few before them. */
export function isRising(rates: readonly number[]): boolean {
    if (rates.length < SPAN * 2) {
        return false;
    }

    const recent = average(rates.slice(-SPAN));
    const before = average(rates.slice(-SPAN * 2, -SPAN));

    return recent > before * RISING_BY;
}

function valuesOf(
    samples: readonly HistorySample[],
    pick: (point: IoPoint) => number | null,
): number[] {
    return samples
        .filter(isPoint)
        .map(pick)
        .filter((value): value is number => value !== null);
}

export function JobFigures({ job, samples, moving, tone }: FiguresProps) {
    const finished =
        job.state.type === 'done' ||
        job.state.type === 'done_with_errors' ||
        job.state.type === 'cancelled';
    const started = moving || job.bytesTotal > 0 || job.filesTotal > 0;
    const rate = splitBytes(job.rate);
    const done = splitBytes(job.bytesDone);
    const rates = valuesOf(samples, (point) => point.rate);
    const rising = moving && isRising(rates);

    return (
        <div className="job-figures" data-count={finished ? 2 : 4}>
            {!finished && (
                <Figure
                    value={moving ? rate.value : '–'}
                    unit={moving ? `${rate.unit}/s` : undefined}
                    label="Speed"
                    spark={
                        <Spark
                            values={rates}
                            label="Speed over the last 5 minutes"
                            tone={rising ? 'success' : tone}
                        />
                    }
                />
            )}
            <Figure
                value={started ? done.value : '–'}
                unit={
                    started
                        ? `${done.unit} of ${formatBytes(job.bytesTotal)}${job.scanDone || !moving ? '' : ' so far'}`
                        : undefined
                }
                label="Copied"
                spark={
                    finished ? undefined : (
                        <Spark
                            values={valuesOf(
                                samples,
                                (point) => point.bytesDone,
                            )}
                            label="Bytes copied over the last 5 minutes"
                            tone={tone === 'success' ? undefined : tone}
                        />
                    )
                }
            />
            {!finished && (
                <Figure
                    value={
                        moving && job.etaSecs !== null
                            ? formatDuration(job.etaSecs)
                            : '–'
                    }
                    label={
                        moving && job.etaSecs === null
                            ? 'Estimating time left'
                            : 'Left'
                    }
                    spark={
                        <Spark
                            values={valuesOf(samples, (point) => point.etaSecs)}
                            label="Time left over the last 5 minutes"
                            tone={tone}
                        />
                    }
                />
            )}
            <Figure
                value={started ? formatCount(job.filesDone) : '–'}
                unit={started ? `of ${formatCount(job.filesTotal)}` : undefined}
                tone={job.filesFailed > 0 ? 'danger' : undefined}
                label={
                    job.filesFailed > 0
                        ? `Files, ${formatCount(job.filesFailed)} failed`
                        : 'Files'
                }
            />
        </div>
    );
}
