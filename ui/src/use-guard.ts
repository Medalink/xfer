import { useCallback } from 'react';
import { useToast } from 'signal-design/react';

/** Runs a call whose result nobody waits for and shows its failure as a toast. */
export function useGuard(): (work: Promise<unknown>) => void {
    const toast = useToast();

    return useCallback(
        (work) => {
            work.catch((cause: unknown) =>
                toast(cause instanceof Error ? cause.message : String(cause), {
                    tone: 'danger',
                    timeout: 0,
                }),
            );
        },
        [toast],
    );
}
