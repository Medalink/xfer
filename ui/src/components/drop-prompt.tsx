import { useEffect, useState } from 'react';
import {
    Button,
    Dialog,
    DialogBody,
    DialogFooter,
    DialogHeader,
    Icon,
    Radio,
    RadioGroup,
    Segment,
    SegmentedControl,
} from 'signal-design/react';

import { baseName, folderOf, plural, shortenPath } from '../format';
import type { DroppedPaths, TransferKind } from '../ports';
import { usePorts } from '../ports-context';
import { TIPS } from '../tips';
import { useGuard } from '../use-guard';
import { useLatest } from '../use-held';
import { Tip } from './tip';

const SHOWN_PATHS = 4;

interface DropPromptProps {
    dropped: DroppedPaths | null;
    onClose: () => void;
}

export function DropPrompt({ dropped, onClose }: DropPromptProps) {
    const shown = useLatest(dropped);

    return (
        <Dialog
            open={dropped !== null}
            onOpenChange={(open) => {
                if (!open) {
                    onClose();
                }
            }}
            className="drop-prompt"
            unmountOnClose
        >
            {shown !== null && (
                <DropForm
                    key={shown.paths.join('\n')}
                    paths={shown.paths}
                    initialKind={shown.kind ?? 'copy'}
                    onClose={onClose}
                />
            )}
        </Dialog>
    );
}

function DropForm({
    paths,
    initialKind,
    onClose,
}: {
    paths: string[];
    initialKind: TransferKind;
    onClose: () => void;
}) {
    const { destinations, xfer } = usePorts();
    const guard = useGuard();
    const [recent, setRecent] = useState<string[]>([]);
    const [dest, setDest] = useState<string | null>(null);
    const [kind, setKind] = useState<TransferKind>(initialKind);

    useEffect(() => {
        let current = true;

        destinations.recent().then(
            (list) => current && setRecent(list),
            () => undefined,
        );

        return () => {
            current = false;
        };
    }, [destinations]);

    const choose = (): void => {
        guard(
            destinations.pickFolder().then((path) => {
                if (path !== null) {
                    setRecent((list) => [
                        path,
                        ...list.filter((entry) => entry !== path),
                    ]);
                    setDest(path);
                }
            }),
        );
    };

    const start = (): void => {
        if (dest === null) {
            return;
        }

        guard(
            xfer
                .addJob({
                    kind: { type: kind },
                    sources: paths,
                    dest,
                    options: null,
                })
                .then(() => destinations.remember(dest)),
        );
        onClose();
    };

    return (
        <>
            <DialogHeader>
                {plural(paths.length, 'item', 'items')} dropped
            </DialogHeader>
            <DialogBody>
                <div className="drop-body">
                    <ul className="drop-files">
                        {paths.slice(0, SHOWN_PATHS).map((path) => (
                            <li key={path} title={path}>
                                <Icon name="file" />
                                <span className="drop-file-name">
                                    {baseName(path)}
                                </span>
                                <span className="drop-file-folder">
                                    {shortenPath(folderOf(path), 28)}
                                </span>
                            </li>
                        ))}
                        {paths.length > SHOWN_PATHS && (
                            <li className="text-fg-muted">
                                and {paths.length - SHOWN_PATHS} more
                            </li>
                        )}
                    </ul>
                    <Tip text={TIPS.transferKind}>
                        <div>
                            <SegmentedControl
                                label="Action"
                                value={kind}
                                onValueChange={(value) =>
                                    setKind(value === 'move' ? 'move' : 'copy')
                                }
                            >
                                <Segment value="copy">Copy</Segment>
                                <Segment value="move">Move</Segment>
                            </SegmentedControl>
                        </div>
                    </Tip>
                    {recent.length > 0 && (
                        <RadioGroup
                            label="Destination"
                            value={dest}
                            onValueChange={setDest}
                        >
                            {recent.map((path) => (
                                <Radio
                                    key={path}
                                    value={path}
                                    label={shortenPath(path, 52)}
                                    title={path}
                                />
                            ))}
                        </RadioGroup>
                    )}
                    <div>
                        <Tip text={TIPS.chooseFolder}>
                            <Button size="sm" onClick={choose}>
                                <Icon name="plus" />
                                Choose folder
                            </Button>
                        </Tip>
                    </div>
                </div>
            </DialogBody>
            <DialogFooter>
                <Tip text={TIPS.closePrompt}>
                    <Button onClick={onClose}>Cancel</Button>
                </Tip>
                <Tip text={kind === 'move' ? TIPS.startMove : TIPS.startCopy}>
                    <Button
                        variant="primary"
                        disabled={dest === null}
                        onClick={start}
                    >
                        {kind === 'move' ? 'Move here' : 'Copy here'}
                    </Button>
                </Tip>
            </DialogFooter>
        </>
    );
}
