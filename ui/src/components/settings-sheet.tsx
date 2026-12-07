import { useEffect, useState } from 'react';
import {
    Badge,
    Button,
    DialogBody,
    DialogHeader,
    Input,
    Segment,
    SegmentedControl,
    Sheet,
    Switch,
} from 'signal-design/react';

import type {
    AppInfo,
    HookStatus,
    Settings,
    UpdateOffer,
    UpdateTrack,
    Verify,
} from '../protocol';
import { usePorts } from '../ports-context';
import { useGuard } from '../use-guard';

const MEGABYTE = 1_000_000;

interface SettingsSheetProps {
    open: boolean;
    onClose: () => void;
}

export function SettingsSheet({ open, onClose }: SettingsSheetProps) {
    return (
        <Sheet
            open={open}
            onOpenChange={(next) => {
                if (!next) {
                    onClose();
                }
            }}
            side="right"
            className="settings-sheet"
            unmountOnClose
        >
            <DialogHeader>Settings</DialogHeader>
            <DialogBody>{open && <SettingsForm />}</DialogBody>
        </Sheet>
    );
}

function SettingsForm() {
    const { xfer, integration, updates } = usePorts();
    const guard = useGuard();
    const [settings, setSettings] = useState<Settings | null>(null);
    const [hooks, setHooks] = useState<HookStatus[]>([]);
    const [info, setInfo] = useState<AppInfo | null>(null);
    const [checked, setChecked] = useState<UpdateOffer | null | undefined>();

    useEffect(() => {
        let current = true;
        const ignore = () => undefined;

        xfer.getSettings().then((next) => current && setSettings(next), ignore);
        integration.status().then((next) => current && setHooks(next), ignore);
        updates.info().then((next) => current && setInfo(next), ignore);

        return () => {
            current = false;
        };
    }, [xfer, integration, updates]);

    const save = (patch: Partial<Settings>): void => {
        if (settings === null) {
            return;
        }

        const next = { ...settings, ...patch };

        setSettings(next);
        guard(xfer.setSettings(next));
    };

    const changeHooks = (work: Promise<void>): void => {
        guard(work.then(() => integration.status()).then(setHooks));
    };

    const changeTrack = (track: UpdateTrack): void => {
        setInfo((current) =>
            current === null ? current : { ...current, track },
        );
        setChecked(undefined);
        guard(updates.setTrack(track));
    };

    const checkNow = (): void => {
        guard(updates.check().then(setChecked));
    };

    const allInstalled =
        hooks.length > 0 && hooks.every((hook) => hook.installed);
    const anyInstalled = hooks.some((hook) => hook.installed);

    return (
        <div className="settings-body sd-regions">
            {settings !== null && (
                <section className="sd-region" aria-label="Copying">
                    <h3 className="sd-region-title">Copying</h3>
                    <div className="setting">
                        <span className="setting-label" id="verify-label">
                            Verify copies by
                        </span>
                        <SegmentedControl
                            label="Verify copies by"
                            inline
                            value={settings.verifyCopies.type}
                            onValueChange={(value) =>
                                save({
                                    verifyCopies: {
                                        type:
                                            value === 'hash' ? 'hash' : 'size',
                                    } satisfies Verify,
                                })
                            }
                        >
                            <Segment value="size">Size</Segment>
                            <Segment value="hash">Hash</Segment>
                        </SegmentedControl>
                    </div>
                    <NumberField
                        label="Workers for small files"
                        value={settings.smallWorkers}
                        min={1}
                        onCommit={(value) => save({ smallWorkers: value })}
                    />
                    <NumberField
                        label="Workers for large files"
                        value={settings.largeWorkers}
                        min={1}
                        onCommit={(value) => save({ largeWorkers: value })}
                    />
                    <NumberField
                        label="Bandwidth limit (MB/s, 0 for none)"
                        value={
                            settings.bandwidthLimit === null
                                ? 0
                                : Math.round(settings.bandwidthLimit / MEGABYTE)
                        }
                        min={0}
                        onCommit={(value) =>
                            save({
                                bandwidthLimit:
                                    value === 0 ? null : value * MEGABYTE,
                            })
                        }
                    />
                    <Switch
                        label="Notify when a transfer finishes"
                        checked={settings.notifyOnFinish}
                        onChange={(event) =>
                            save({
                                notifyOnFinish: event.currentTarget.checked,
                            })
                        }
                    />
                </section>
            )}
            <section className="sd-region" aria-label="File manager">
                <h3 className="sd-region-title">File manager</h3>
                <ul className="hook-list">
                    {hooks.map((hook) => (
                        <li key={hook.name} className="hook">
                            <div className="hook-text">
                                <p className="hook-name">{hook.name}</p>
                                <p className="hook-detail" title={hook.detail}>
                                    {hook.detail}
                                </p>
                            </div>
                            <Badge
                                tone={hook.installed ? 'success' : 'neutral'}
                            >
                                {hook.installed ? 'Installed' : 'Not installed'}
                            </Badge>
                        </li>
                    ))}
                </ul>
                <div className="settings-actions">
                    <Button
                        disabled={allInstalled}
                        onClick={() => changeHooks(integration.install())}
                    >
                        Install
                    </Button>
                    <Button
                        disabled={!anyInstalled}
                        onClick={() => changeHooks(integration.uninstall())}
                    >
                        Uninstall
                    </Button>
                </div>
            </section>
            {info !== null && (
                <section className="sd-region" aria-label="Updates">
                    <h3 className="sd-region-title">Updates</h3>
                    <div className="setting">
                        <span className="setting-label">Update track</span>
                        <SegmentedControl
                            label="Update track"
                            inline
                            value={info.track}
                            onValueChange={(value) =>
                                changeTrack(
                                    value === 'beta' ? 'beta' : 'release',
                                )
                            }
                        >
                            <Segment value="release">Release</Segment>
                            <Segment value="beta">Beta</Segment>
                        </SegmentedControl>
                    </div>
                    <div className="setting">
                        <span className="setting-label tabular-nums">
                            Version {info.version}
                        </span>
                        <Button onClick={checkNow}>Check for updates</Button>
                    </div>
                    {checked === null && (
                        <p className="text-fg-muted">This version is current</p>
                    )}
                    {checked !== undefined && checked !== null && (
                        <p>Version {checked.version} is available</p>
                    )}
                </section>
            )}
        </div>
    );
}

function NumberField({
    label,
    value,
    min,
    onCommit,
}: {
    label: string;
    value: number;
    min: number;
    onCommit: (value: number) => void;
}) {
    const [draft, setDraft] = useState(String(value));

    const commit = (): void => {
        const parsed = Math.floor(Number(draft));

        if (Number.isFinite(parsed) && parsed >= min) {
            if (parsed !== value) {
                onCommit(parsed);
            }
        } else {
            setDraft(String(value));
        }
    };

    return (
        <label className="setting">
            <span className="setting-label">{label}</span>
            <Input
                className="setting-number"
                type="number"
                inputMode="numeric"
                min={min}
                value={draft}
                onChange={(event) => setDraft(event.currentTarget.value)}
                onBlur={commit}
                onKeyDown={(event) => {
                    if (event.key === 'Enter') {
                        commit();
                    }
                }}
            />
        </label>
    );
}
