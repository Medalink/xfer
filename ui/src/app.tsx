import { useCallback, useEffect, useRef, useState } from 'react';
import { Button, Icon } from 'signal-design/react';

import { ConflictSheet } from './components/conflict-sheet';
import { Disconnected } from './components/disconnected';
import { DropPrompt } from './components/drop-prompt';
import { DropZone } from './components/drop-zone';
import { JobRow } from './components/job-row';
import { SettingsSheet } from './components/settings-sheet';
import { Tip } from './components/tip';
import { UpdateBanner } from './components/update-banner';
import { canPause, canResume } from './job-words';
import { motionMs } from './motion';
import type { DroppedPaths, Ports } from './ports';
import { PortsProvider, usePorts } from './ports-context';
import type { JobId, JobSummary } from './protocol';
import { TIPS } from './tips';
import { useFlip } from './use-flip';
import { useGuard } from './use-guard';
import { useLeaving } from './use-leaving';
import { useTransfers, type ConflictArrival } from './use-transfers';

const newestFirst = (a: JobSummary, b: JobSummary): number =>
    b.createdAt - a.createdAt || b.id - a.id;

export function App({ ports }: { ports: Ports }) {
    return (
        <PortsProvider value={ports}>
            <Transfers />
        </PortsProvider>
    );
}

function Transfers() {
    const { xfer, drops } = usePorts();
    const guard = useGuard();
    const [reviewId, setReviewId] = useState<JobId | null>(null);
    const [dropped, setDropped] = useState<DroppedPaths | null>(null);
    const [dragging, setDragging] = useState(false);
    const [settingsOpen, setSettingsOpen] = useState(false);
    const list = useRef<HTMLUListElement>(null);

    const onConflict = useCallback((arrival: ConflictArrival) => {
        if (document.hasFocus()) {
            setReviewId((current) => current ?? arrival.job);
        }
    }, []);
    const { connected, jobs, history } = useTransfers(xfer, onConflict);
    const rows = useLeaving(jobs, newestFirst, motionMs('--sd-motion-exit'));

    useFlip(list, rows.map(({ item }) => item.id).join());

    useEffect(
        () =>
            drops.onDrop((event) => {
                if (event.type === 'over') {
                    setDragging(true);
                    return;
                }

                setDragging(false);

                if (event.type === 'paths' && event.paths.length > 0) {
                    setDropped({ paths: event.paths, kind: event.kind });
                }
            }),
        [drops],
    );

    const reviewJob =
        jobs.find((job) => job.id === reviewId && job.conflicts > 0) ?? null;
    const review = useCallback((job: JobSummary) => setReviewId(job.id), []);

    return (
        <div className="app">
            <UpdateBanner />
            <header className="app-header">
                <h1 className="app-title">Transfers</h1>
                {connected && (
                    <div className="app-header-actions">
                        <Tip text={TIPS.pauseAll}>
                            <Button
                                disabled={!jobs.some(canPause)}
                                onClick={() => guard(xfer.pauseAll())}
                            >
                                <Icon name="pause" />
                                Pause all
                            </Button>
                        </Tip>
                        <Tip text={TIPS.resumeAll}>
                            <Button
                                disabled={!jobs.some(canResume)}
                                onClick={() => guard(xfer.resumeAll())}
                            >
                                <Icon name="play" />
                                Resume all
                            </Button>
                        </Tip>
                        <Tip text={TIPS.settings}>
                            <Button
                                variant="ghost"
                                onClick={() => setSettingsOpen(true)}
                            >
                                <Icon name="settings" />
                                Settings
                            </Button>
                        </Tip>
                    </div>
                )}
            </header>
            <main className="app-main" id="main" tabIndex={-1}>
                {!connected ? (
                    <Disconnected />
                ) : rows.length === 0 ? (
                    <div className="empty-drop">
                        <Icon name="download" className="empty-drop-icon" />
                        <h2 className="empty-drop-title">
                            Drop files or folders here
                        </h2>
                    </div>
                ) : (
                    <ul className="job-list" ref={list}>
                        {rows.map(({ item, leaving }) => (
                            <JobRow
                                key={item.id}
                                job={item}
                                history={history}
                                leaving={leaving}
                                onReview={review}
                            />
                        ))}
                    </ul>
                )}
            </main>
            <DropZone active={dragging} />
            <DropPrompt dropped={dropped} onClose={() => setDropped(null)} />
            <ConflictSheet job={reviewJob} onClose={() => setReviewId(null)} />
            <SettingsSheet
                open={settingsOpen}
                onClose={() => setSettingsOpen(false)}
            />
        </div>
    );
}
