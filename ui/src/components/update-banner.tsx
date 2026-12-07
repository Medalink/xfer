import { useEffect, useState } from 'react';
import { Button } from 'signal-design/react';

import type { UpdateOffer } from '../protocol';
import { usePorts } from '../ports-context';

const RECHECK_MS = 6 * 60 * 60 * 1000;

type Phase = 'idle' | 'installing' | 'failed';

export function UpdateBanner() {
    const { updates } = usePorts();
    const [offer, setOffer] = useState<UpdateOffer | null>(null);
    const [phase, setPhase] = useState<Phase>('idle');

    useEffect(() => {
        let current = true;
        let checkedAt = 0;

        const check = (): void => {
            if (Date.now() - checkedAt < RECHECK_MS) {
                return;
            }

            checkedAt = Date.now();
            updates.check().then(
                (next) => current && next !== null && setOffer(next),
                () => undefined,
            );
        };

        check();
        window.addEventListener('focus', check);

        return () => {
            current = false;
            window.removeEventListener('focus', check);
        };
    }, [updates]);

    if (offer === null) {
        return null;
    }

    const install = (): void => {
        setPhase('installing');
        updates.install().catch(() => setPhase('failed'));
    };

    return (
        <div className="sd-banner" data-tone="pending" role="status">
            <b>
                {phase === 'failed'
                    ? 'The update did not install'
                    : `Version ${offer.version} is ready`}
            </b>
            <div className="sd-banner-actions">
                <Button
                    size="sm"
                    busy={phase === 'installing'}
                    disabled={phase === 'installing'}
                    onClick={install}
                >
                    {phase === 'failed' ? 'Try again' : 'Restart to update'}
                </Button>
            </div>
        </div>
    );
}
