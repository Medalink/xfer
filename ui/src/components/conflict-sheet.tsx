import { useState } from 'react';
import {
    Badge,
    Button,
    Checkbox,
    DialogBody,
    DialogFooter,
    DialogHeader,
    Icon,
    Sheet,
} from 'signal-design/react';

import {
    baseName,
    folderOf,
    formatBytes,
    formatDay,
    formatTime,
    plural,
    shortenPath,
} from '../format';
import type { Decision, ItemFilter, JobSummary } from '../protocol';
import { usePorts } from '../ports-context';
import { DECISION_TIPS } from '../tips';
import { useGuard } from '../use-guard';
import { useLatest } from '../use-held';
import { useItems } from '../use-items';
import { Swap } from './swap';
import { Tip } from './tip';

const CONFLICTS: ItemFilter = { type: 'conflicts' };

interface ConflictSheetProps {
    job: JobSummary | null;
    onClose: () => void;
}

const CHOICES: { decision: Decision; label: string }[] = [
    { decision: { type: 'keep_both' }, label: 'Keep both' },
    { decision: { type: 'overwrite' }, label: 'Overwrite' },
    { decision: { type: 'skip' }, label: 'Skip' },
    { decision: { type: 'overwrite_if_newer' }, label: 'Newer wins' },
];

function Side({
    title,
    size,
    mtime,
    newer,
}: {
    title: string;
    size: number;
    mtime: number;
    newer: boolean;
}) {
    return (
        <div
            className="sd-stat-box conflict-side"
            data-newer={newer ? '' : undefined}
        >
            <span className="sd-stat-label">{title}</span>
            <span className="sd-stat-value">{formatBytes(size)}</span>
            <span className="sd-stat-sub">{formatDay(mtime)}</span>
            <span className="sd-stat-sub">{formatTime(mtime)}</span>
            <span className="conflict-flag">
                {newer && <Badge solid>Newer</Badge>}
            </span>
        </div>
    );
}

export function ConflictSheet({ job, onClose }: ConflictSheetProps) {
    const { xfer } = usePorts();
    const guard = useGuard();
    const [applyToAll, setApplyToAll] = useState(false);
    const open = job !== null;
    const shown = useLatest(job);
    const page = useItems(
        xfer,
        shown?.id ?? 0,
        CONFLICTS,
        1,
        open,
        shown?.conflicts ?? 0,
    );
    const item = page.items[0];
    const others = Math.max(0, (shown?.conflicts ?? 0) - 1);

    const choose = (decision: Decision): void => {
        if (job === null || item === undefined) {
            return;
        }

        const target = applyToAll
            ? ({ type: 'all_conflicts' } as const)
            : ({ type: 'item', item: item.id } as const);

        setApplyToAll(false);
        guard(xfer.resolve(job.id, target, decision));
    };

    const existing = item?.existing ?? null;
    const folder = item === undefined ? '' : folderOf(item.rel);
    const incomingNewer =
        existing !== null &&
        item !== undefined &&
        item.srcMtime > existing.mtime;
    const existingNewer =
        existing !== null &&
        item !== undefined &&
        existing.mtime > item.srcMtime;

    return (
        <Sheet
            open={open}
            onOpenChange={(next) => {
                if (!next) {
                    setApplyToAll(false);
                    onClose();
                }
            }}
            side="right"
            className="conflict-sheet"
        >
            <DialogHeader>
                {shown === null
                    ? 'Conflicts'
                    : plural(shown.conflicts, 'conflict', 'conflicts')}
            </DialogHeader>
            <DialogBody>
                {item === undefined || existing === null ? (
                    <p className="text-fg-muted">No conflicts</p>
                ) : (
                    <Swap id={String(item.id)}>
                        <div className="conflict-body">
                            <div className="conflict-file">
                                <p className="conflict-name" title={item.rel}>
                                    {baseName(item.rel)}
                                </p>
                                <p
                                    className="conflict-folder"
                                    title={shown?.dest ?? ''}
                                >
                                    <Icon name="arrow-right" />
                                    <span>
                                        {folder === ''
                                            ? shortenPath(shown?.dest ?? '', 36)
                                            : folder}
                                    </span>
                                </p>
                            </div>
                            <div className="conflict-sides">
                                <Side
                                    title="Already there"
                                    size={existing.size}
                                    mtime={existing.mtime}
                                    newer={existingNewer}
                                />
                                <Side
                                    title="Incoming"
                                    size={item.size}
                                    mtime={item.srcMtime}
                                    newer={incomingNewer}
                                />
                            </div>
                        </div>
                    </Swap>
                )}
            </DialogBody>
            <DialogFooter>
                <div className="conflict-footer">
                    {others > 0 && (
                        <Checkbox
                            label={`Do this for the other ${plural(others, 'conflict', 'conflicts')}`}
                            checked={applyToAll}
                            onChange={(event) =>
                                setApplyToAll(event.currentTarget.checked)
                            }
                        />
                    )}
                    <div className="conflict-choices">
                        {CHOICES.map(({ decision, label }) => (
                            <Tip
                                key={decision.type}
                                text={DECISION_TIPS[decision.type]}
                            >
                                <Button
                                    disabled={item === undefined}
                                    onClick={() => choose(decision)}
                                >
                                    {label}
                                </Button>
                            </Tip>
                        ))}
                    </div>
                </div>
            </DialogFooter>
        </Sheet>
    );
}
