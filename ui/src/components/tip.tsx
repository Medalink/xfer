import type { ReactElement } from 'react';
import { Tooltip } from 'signal-design/react';

const TIP_DELAY_MS = 400;

/** A one-line explanation of what `children` does, shown after the pointer rests on it. */
export function Tip({
    text,
    children,
}: {
    text: string;
    children: ReactElement;
}) {
    return (
        <Tooltip content={text} delay={TIP_DELAY_MS}>
            {children}
        </Tooltip>
    );
}
