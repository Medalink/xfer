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

import {
    baseName,
    formatBytes,
    formatDuration,
    formatRate,
    percent,
    plural,
    shortenPath,
} from '../format';
import {
    actionsFor,
    stateTone,
    needsDecision,
    stateWords,
    type JobAction,
} from '../job-words';
import type { JobSummary } from '../protocol';
import { usePorts } from '../ports-context';
import { useClock } from '../use-clock';
import { useGuard } from '../use-guard';
import { useHeld } from '../use-held';
import { JobDetails } from './job-details';
import { ProgressBar } from './progress-bar';
import { Swap } from './swap';

interface JobRowProps {
    job: JobSummary;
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
    remove: 'Remove',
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

export function JobRow({ job, leaving, onReview }: JobRowProps) {
    const { xfer } = usePorts();
    const guard = useGuard();
    const [expanded, setExpanded] = useState(false);
    const [confirmCancel, setConfirmCancel] = useState(false);
    const detailsMounted = useHeld(expanded, '--sd-motion-move');
    const now = useClock(job.state.type === 'waiting');
    const blocked = needsDecision(job);
    const tone = blocked ? 'warning' : stateTone(job.state);
    const running = job.state.type === 'running';
    const scanning = running && !job.scanDone && job.bytesTotal === 0;
    const started = running || job.bytesTotal > 0 || job.filesTotal > 0;
    const live =
        !blocked &&
        (running ||
            job.state.type === 'paused' ||
            job.state.type === 'waiting');
    const finished = job.state.type === 'done';
    const barTone =
        tone === 'success' || tone === 'danger' || tone === 'warning'
            ? tone
            : undefined;
    const actions = actionsFor(job);
    const shownPercent = finished
        ? 100
        : Math.floor(percent(job.bytesDone, job.bytesTotal));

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
                    <ProgressBar
                        label={`Progress of ${sourcesLabel(job.sources)}`}
                        done={job.bytesDone}
                        total={job.bytesTotal}
                        tone={barTone}
                        unknown={scanning}
                    />
                    <div className="job-readout">
                        <p className="job-state" data-tone={tone ?? undefined}>
                            <span
                                className="sd-dot"
                                data-tone={tone ?? undefined}
                            />
                            <Swap id={blocked ? 'blocked' : job.state.type}>
                                {stateWords(job, now)}
                            </Swap>
                        </p>
                        <div
                            className="job-stats tabular-nums"
                            data-live={live ? '' : undefined}
                        >
                            <span className="job-stat-bytes">
                                {started ? (
                                    <>
                                        <b>{formatBytes(job.bytesDone)}</b> of{' '}
                                        {formatBytes(job.bytesTotal)}
                                        {job.scanDone || !running
                                            ? ''
                                            : ' so far'}
                                    </>
                                ) : (
                                    'Not started'
                                )}
                            </span>
                            {live && (
                                <>
                                    <span className="job-stat-rate">
                                        {running ? formatRate(job.rate) : ''}
                                    </span>
                                    <span className="job-stat-eta">
                                        {running
                                            ? job.etaSecs === null
                                                ? 'Estimating time'
                                                : `${formatDuration(job.etaSecs)} left`
                                            : ''}
                                    </span>
                                </>
                            )}
                            <span className="job-stat-files">
                                {started &&
                                    `${plural(job.filesDone, 'file', 'files')} of ${job.filesTotal.toLocaleString()}`}
                            </span>
                        </div>
                    </div>
                    <div className="job-foot">
                        <div className="job-foot-start">
                            {job.conflicts > 0 && (
                                <Button
                                    size="sm"
                                    tone="warning"
                                    onClick={() => onReview(job)}
                                >
                                    {`Resolve ${plural(job.conflicts, 'conflict', 'conflicts')}`}
                                </Button>
                            )}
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
                        </div>
                        <Swap id={actions.join()} align="end">
                            <span className="job-actions">
                                {actions.map((action, index) => (
                                    <Button
                                        key={action}
                                        size="sm"
                                        variant={
                                            index === 0 ? 'default' : 'ghost'
                                        }
                                        onClick={() => act(action)}
                                    >
                                        <Icon name={ICONS[action]} />
                                        {LABELS[action]}
                                    </Button>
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
