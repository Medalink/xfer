import { useState } from 'react';
import {
    Badge,
    Button,
    Card,
    CardBody,
    Dialog,
    DialogBody,
    DialogFooter,
    DialogHeader,
    Icon,
    type IconName,
} from 'signal-design/react';

import { baseName, percent, plural, shortenPath } from '../format';
import { isPoint, type JobHistory } from '../io-history';
import {
    acceptsDecisions,
    actionsFor,
    chartShowsFor,
    needsDecision,
    stateTone,
    stateWords,
    type JobAction,
} from '../job-words';
import type { JobSummary } from '../protocol';
import { usePorts } from '../ports-context';
import { ACTION_TIPS, TIPS } from '../tips';
import { useClock } from '../use-clock';
import { useGuard } from '../use-guard';
import { useHeld } from '../use-held';
import { useJobHistory } from '../use-job-history';
import { IoChart } from './io-chart';
import { JobDetails } from './job-details';
import { JobFigures } from './job-figures';
import { Swap } from './swap';
import { Tip } from './tip';

interface JobRowProps {
    job: JobSummary;
    history: JobHistory;
    leaving: boolean;
    onReview: (job: JobSummary) => void;
}

const LABELS: Record<JobAction, string> = {
    pause: 'Pause',
    resume: 'Resume',
    cancel: 'Cancel',
    retry_now: 'Retry now',
    start_now: 'Start now',
    retry_failed: 'Retry failed',
    remove: 'Remove from list',
};

const ICONS: Record<JobAction, IconName> = {
    pause: 'pause',
    resume: 'play',
    cancel: 'close',
    retry_now: 'sync',
    start_now: 'play',
    retry_failed: 'redo',
    remove: 'delete',
};

function sourcesLabel(sources: string[]): string {
    const [first] = sources;

    return sources.length === 1 && first !== undefined
        ? baseName(first)
        : plural(sources.length, 'item', 'items');
}

export function JobRow({ job, history, leaving, onReview }: JobRowProps) {
    const { xfer } = usePorts();
    const guard = useGuard();
    const [expanded, setExpanded] = useState(false);
    const [confirmCancel, setConfirmCancel] = useState(false);
    const samples = useJobHistory(history, job.id);
    const detailsMounted = useHeld(expanded, '--sd-motion-move');
    const now = useClock(job.state.type === 'waiting');
    const blocked = needsDecision(job);
    const tone = blocked ? 'warning' : stateTone(job.state);
    const running = job.state.type === 'running';
    const scanning = running && !job.scanDone && job.bytesTotal === 0;
    const moving = running && !blocked;
    const finished = job.state.type === 'done';
    const chartOn = chartShowsFor(job, samples.some(isPoint));
    const chartMounted = useHeld(chartOn, '--sd-motion-move');
    const actions = actionsFor(job, chartOn);
    const shownPercent = finished
        ? 100
        : Math.floor(percent(job.bytesDone, job.bytesTotal));
    const figureTone =
        tone === 'success' || tone === 'danger' || tone === 'warning'
            ? tone
            : undefined;

    const act = (action: JobAction): void => {
        switch (action) {
            case 'pause':
                return guard(xfer.pause(job.id));
            case 'resume':
                return guard(xfer.resume(job.id));
            case 'cancel':
                return setConfirmCancel(true);
            case 'retry_now':
                return guard(xfer.retryNow(job.id));
            case 'start_now':
                return guard(xfer.startNow(job.id));
            case 'retry_failed':
                return guard(xfer.retryFailed(job.id));
            case 'remove':
                return guard(xfer.remove(job.id));
        }
    };

    const chartAction: JobAction | null =
        job.state.type === 'running' || job.state.type === 'waiting'
            ? 'pause'
            : job.state.type === 'paused'
              ? 'resume'
              : null;

    return (
        <li
            className="job-row"
            data-flip={job.id}
            data-leaving={leaving ? '' : undefined}
        >
            <Card>
                <CardBody>
                    <div className="job-head">
                        <div className="job-who">
                            <div className="job-title">
                                <Badge>
                                    {job.kind.type === 'move' ? 'Move' : 'Copy'}
                                </Badge>
                                <span
                                    className="job-name"
                                    title={job.sources.join('\n')}
                                >
                                    {sourcesLabel(job.sources)}
                                </span>
                            </div>
                            <p className="job-dest" title={job.dest}>
                                <Icon name="arrow-right" />
                                <span className="sd-sr-only">to</span>
                                <span>{shortenPath(job.dest)}</span>
                            </p>
                        </div>
                        <p className="job-percent" aria-hidden="true">
                            {scanning ? (
                                <span className="job-percent-wait">…</span>
                            ) : (
                                <>
                                    {shownPercent}
                                    <small>%</small>
                                </>
                            )}
                        </p>
                    </div>
                    <div
                        className="job-chart-drawer"
                        data-open={chartOn ? '' : undefined}
                    >
                        <div className="job-chart-inner">
                            {chartMounted && (
                                <IoChart
                                    samples={samples}
                                    label={`Speed and disk pressure of ${sourcesLabel(job.sources)} over the last 5 minutes`}
                                    status={
                                        <span
                                            className="sd-status"
                                            data-tone={
                                                moving
                                                    ? 'success'
                                                    : job.state.type ===
                                                            'waiting' || blocked
                                                      ? 'warning'
                                                      : undefined
                                            }
                                            data-live={moving ? '' : undefined}
                                        >
                                            {moving
                                                ? 'live'
                                                : blocked
                                                  ? 'idle'
                                                  : job.state.type}
                                        </span>
                                    }
                                    control={
                                        chartAction !== null && (
                                            <Tip
                                                text={ACTION_TIPS[chartAction]}
                                            >
                                                <Button
                                                    size="sm"
                                                    aria-pressed={
                                                        job.state.type ===
                                                        'paused'
                                                    }
                                                    onClick={() =>
                                                        act(chartAction)
                                                    }
                                                >
                                                    <Icon
                                                        name={
                                                            ICONS[chartAction]
                                                        }
                                                    />
                                                    {LABELS[chartAction]}
                                                </Button>
                                            </Tip>
                                        )
                                    }
                                />
                            )}
                        </div>
                    </div>
                    <p className="job-state" data-tone={tone ?? undefined}>
                        <span
                            className="sd-dot"
                            data-tone={tone ?? undefined}
                        />
                        <Swap id={blocked ? 'blocked' : job.state.type}>
                            {stateWords(job, now)}
                        </Swap>
                    </p>
                    <JobFigures
                        job={job}
                        samples={samples}
                        moving={moving}
                        tone={figureTone}
                    />
                    <div className="job-foot">
                        <div className="job-foot-start">
                            {acceptsDecisions(job) && (
                                <Tip text={TIPS.resolve}>
                                    <Button
                                        size="sm"
                                        tone="warning"
                                        onClick={() => onReview(job)}
                                    >
                                        {`Resolve ${plural(job.conflicts, 'conflict', 'conflicts')}`}
                                    </Button>
                                </Tip>
                            )}
                            <Tip
                                text={
                                    expanded
                                        ? TIPS.hideDetails
                                        : TIPS.showDetails
                                }
                            >
                                <Button
                                    size="sm"
                                    variant="ghost"
                                    className="job-toggle"
                                    aria-expanded={expanded}
                                    onClick={() => setExpanded(!expanded)}
                                >
                                    <Icon name="chevron-down" />
                                    {expanded ? 'Hide details' : 'Show details'}
                                </Button>
                            </Tip>
                        </div>
                        <Swap id={actions.join()} align="end">
                            <span className="job-actions">
                                {actions.map((action, index) => (
                                    <Tip
                                        key={action}
                                        text={ACTION_TIPS[action]}
                                    >
                                        <Button
                                            size="sm"
                                            variant={
                                                index === 0 &&
                                                action !== 'cancel'
                                                    ? 'default'
                                                    : 'ghost'
                                            }
                                            onClick={() => act(action)}
                                        >
                                            <Icon name={ICONS[action]} />
                                            {LABELS[action]}
                                        </Button>
                                    </Tip>
                                ))}
                            </span>
                        </Swap>
                    </div>
                    <div
                        className="job-more"
                        data-open={expanded ? '' : undefined}
                    >
                        <div className="job-more-inner">
                            {detailsMounted && (
                                <JobDetails
                                    job={job}
                                    onReview={() => onReview(job)}
                                />
                            )}
                        </div>
                    </div>
                </CardBody>
            </Card>
            <Dialog
                open={confirmCancel}
                onOpenChange={setConfirmCancel}
                size="sm"
                unmountOnClose
            >
                <DialogHeader>Cancel this transfer?</DialogHeader>
                <DialogBody>
                    <p>
                        Files already copied stay at the destination. Partial
                        files are removed, and a move never restores deleted
                        sources.
                    </p>
                </DialogBody>
                <DialogFooter>
                    <Button onClick={() => setConfirmCancel(false)}>
                        Keep transferring
                    </Button>
                    <Button
                        tone="danger"
                        onClick={() => {
                            setConfirmCancel(false);
                            guard(xfer.cancel(job.id));
                        }}
                    >
                        Cancel transfer
                    </Button>
                </DialogFooter>
            </Dialog>
        </li>
    );
}
