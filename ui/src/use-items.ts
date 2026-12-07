import { useEffect, useState } from 'react';

import type { ItemPage, XferGateway } from './ports';
import type { ItemFilter, JobId } from './protocol';

const EMPTY: ItemPage = { items: [], total: 0 };

/**
 * One page of a job's items. Loads while `enabled` and again whenever
 * `version` changes (the job's counters moved), keeping the last page meanwhile.
 */
export function useItems(
    xfer: XferGateway,
    job: JobId,
    filter: ItemFilter,
    limit: number,
    enabled: boolean,
    version: number,
): ItemPage {
    const [page, setPage] = useState(EMPTY);

    useEffect(() => {
        if (!enabled) {
            return;
        }

        let current = true;

        xfer.items(job, filter, 0, limit).then(
            (next) => current && setPage(next),
            () => undefined,
        );

        return () => {
            current = false;
        };
    }, [xfer, job, filter, limit, enabled, version]);

    return page;
}
