import { useEffect, useRef, useState, type ReactNode } from 'react';
import {
    createChart,
    type ChartOptions,
    type Point,
    type Series,
    type SignalChart,
} from 'signal-design/charts';

import { HISTORY_MS, type HistorySample, isPoint } from '../io-history';
import { reducedMotion } from '../motion';
import type { Latency } from '../protocol';

type RateUnit = 'MB/s' | 'GB/s';

const BYTES_PER_UNIT: Record<RateUnit, number> = {
    'MB/s': 1e6,
    'GB/s': 1e9,
};
const TO_GB_AT = 1e9;
const BACK_TO_MB_BELOW = 4e8;

const READ = 'Read';
const WRITE = 'Write';
const READ_LATENCY = 'Read latency';
const WRITE_LATENCY = 'Write latency';

type Update = Point & { min?: number; max?: number };

function peakBytesPerSec(samples: readonly HistorySample[]): number {
    let peak = 0;

    for (const sample of samples) {
        if (isPoint(sample)) {
            peak = Math.max(
                peak,
                sample.readBytesPerSec,
                sample.writeBytesPerSec,
            );
        }
    }

    return peak;
}

function nextUnit(current: RateUnit, peak: number): RateUnit {
    if (current === 'MB/s') {
        return peak >= TO_GB_AT ? 'GB/s' : current;
    }

    return peak < BACK_TO_MB_BELOW ? 'MB/s' : current;
}

function roundMs(ms: number): number {
    if (ms >= 100) {
        return Math.round(ms);
    }

    return ms >= 10 ? Math.round(ms * 10) / 10 : Math.round(ms * 100) / 100;
}

function latencyUpdate(at: number, latency: Latency | null): Update {
    return latency === null
        ? { x: at, y: null, min: Number.NaN, max: Number.NaN }
        : {
              x: at,
              y: roundMs(latency.avgMs),
              min: roundMs(latency.minMs),
              max: roundMs(latency.maxMs),
          };
}

function updatesFor(
    samples: readonly HistorySample[],
    unit: RateUnit,
): Record<string, Update[]> {
    const per = BYTES_PER_UNIT[unit];
    const updates: Record<string, Update[]> = {
        [READ]: [],
        [WRITE]: [],
        [READ_LATENCY]: [],
        [WRITE_LATENCY]: [],
    };

    for (const sample of samples) {
        if (!isPoint(sample)) {
            for (const list of Object.values(updates)) {
                list.push(latencyUpdate(sample.at, null));
            }

            continue;
        }

        updates[READ]?.push({ x: sample.at, y: sample.readBytesPerSec / per });
        updates[WRITE]?.push({
            x: sample.at,
            y: sample.writeBytesPerSec / per,
        });
        updates[READ_LATENCY]?.push(latencyUpdate(sample.at, sample.readMs));
        updates[WRITE_LATENCY]?.push(latencyUpdate(sample.at, sample.writeMs));
    }

    return updates;
}

function seriesFor(
    samples: readonly HistorySample[],
    unit: RateUnit,
): Series[] {
    const updates = updatesFor(samples, unit);
    const plain = (label: string): Point[] =>
        (updates[label] ?? []).map(({ x, y }) => ({ x, y }));
    const band = (label: string, edge: 'min' | 'max'): Point[] =>
        (updates[label] ?? []).map((update) => ({
            x: update.x,
            y: update[edge] ?? null,
        }));

    return [
        {
            label: READ,
            kind: 'up',
            unit: ` ${unit}`,
            data: plain(READ),
        },
        {
            label: WRITE,
            kind: 'down',
            unit: ` ${unit}`,
            data: plain(WRITE),
        },
        {
            label: READ_LATENCY,
            kind: 'up',
            unit: ' ms',
            axis: 'y1',
            data: plain(READ_LATENCY),
        },
        {
            label: WRITE_LATENCY,
            kind: 'rtt',
            unit: ' ms',
            axis: 'y1',
            data: plain(WRITE_LATENCY),
            min: band(WRITE_LATENCY, 'min'),
            max: band(WRITE_LATENCY, 'max'),
        },
    ];
}

function optionsFor(
    samples: readonly HistorySample[],
    unit: RateUnit,
): ChartOptions {
    const now = Date.now();

    return {
        preset: 'core',
        series: seriesFor(samples, unit),
        unit: ` ${unit}`,
        bucketSeconds: 1,
        live: 1,
        window: HISTORY_MS,
        xMin: now - HISTORY_MS,
        xMax: now,
        scroll: !reducedMotion(),
        scaleMode: 'clamp',
        heat: false,
        bursts: false,
        rhythm: false,
        select: false,
        effects: 'off',
        secondaryWeight: 38,
        labels: {
            primary: 'Speed',
            secondary: 'Disk pressure · ms per read and write',
        },
    };
}

interface Live {
    chart: SignalChart;
    unit: RateUnit;
    at: number;
}

interface IoChartProps {
    samples: readonly HistorySample[];
    label: string;
    status: ReactNode;
    control: ReactNode;
}

export function IoChart({ samples, label, status, control }: IoChartProps) {
    const canvas = useRef<HTMLCanvasElement>(null);
    const live = useRef<Live | null>(null);
    const [unit, setUnit] = useState<RateUnit>('MB/s');
    const wanted = nextUnit(unit, peakBytesPerSec(samples));

    if (wanted !== unit) {
        setUnit(wanted);
    }

    useEffect(
        () => () => {
            live.current?.chart.destroy();
            live.current = null;
        },
        [unit],
    );

    useEffect(() => {
        const element = canvas.current;

        if (element === null) {
            return;
        }

        const newest = samples.at(-1)?.at ?? 0;

        if (live.current === null) {
            live.current = {
                chart: createChart(element, optionsFor(samples, unit)),
                unit,
                at: newest,
            };

            return;
        }

        const fresh = samples.filter((sample) => sample.at > live.current!.at);

        if (fresh.length === 0) {
            return;
        }

        live.current.chart.append(updatesFor(fresh, unit));
        live.current.at = newest;
    }, [samples, unit]);

    return (
        <figure className="sd-chart job-chart" data-chart-theme="mono">
            <div className="sd-chart-bar">
                <div>
                    <span className="sd-label sd-label-strong">
                        Transfer speed
                    </span>
                    {status}
                </div>
                {control}
            </div>
            <div className="sd-chart-plot">
                <canvas role="img" aria-label={label} ref={canvas} />
            </div>
        </figure>
    );
}
