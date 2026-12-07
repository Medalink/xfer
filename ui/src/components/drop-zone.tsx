import { Icon } from 'signal-design/react';

import { useHeld } from '../use-held';

export function DropZone({ active }: { active: boolean }) {
    const mounted = useHeld(active, '--sd-motion-exit');

    if (!mounted) {
        return null;
    }

    return (
        <div
            className="drop-zone"
            role="status"
            data-active={active ? '' : undefined}
        >
            <Icon name="download" className="drop-zone-icon" />
            <p className="drop-zone-text">Drop to copy or move</p>
        </div>
    );
}
