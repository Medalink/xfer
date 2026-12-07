export type MotionToken =
    | '--sd-motion-press'
    | '--sd-motion-fast'
    | '--sd-motion-enter'
    | '--sd-motion-exit'
    | '--sd-motion-move';

export type EaseToken = '--sd-ease-enter' | '--sd-ease-exit' | '--sd-ease-move';

export function reducedMotion(): boolean {
    return window.matchMedia('(prefers-reduced-motion: reduce)').matches;
}

const durations = new Map<MotionToken, number>();

/** A signal motion token in milliseconds; 0 under reduced motion. */
export function motionMs(token: MotionToken): number {
    if (reducedMotion()) {
        return 0;
    }

    let ms = durations.get(token);

    if (ms === undefined) {
        const value = getComputedStyle(document.documentElement)
            .getPropertyValue(token)
            .trim();

        ms = value.endsWith('ms')
            ? parseFloat(value)
            : value.endsWith('s')
              ? parseFloat(value) * 1000
              : 0;
        durations.set(token, ms);
    }

    return ms;
}

export function motionEase(token: EaseToken): string {
    return (
        getComputedStyle(document.documentElement)
            .getPropertyValue(token)
            .trim() || 'ease'
    );
}
