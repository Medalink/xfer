import { useSyncExternalStore } from 'react';

import type { HistorySample, JobHistory } from './io-history';
import type { JobId } from './protocol';

export function useJobHistory(
    history: JobHistory,
    job: JobId,
): readonly HistorySample[] {
    return useSyncExternalStore(history.subscribe, () => history.samples(job));
}
