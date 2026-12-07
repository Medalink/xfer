import type { Command } from '../protocol';

/**
 * The daemon writes and reads enums without data (kind, verify, decision,
 * filter) as bare snake_case strings. The webview works with `{ type }`
 * objects, so the adapter settles that here, the mirror of `decode.ts`.
 */
export function encodeCommand(cmd: Command): unknown {
    switch (cmd.type) {
        case 'add_job':
            return {
                ...cmd,
                kind: cmd.kind.type,
                options: cmd.options && {
                    verify: cmd.options.verify.type,
                    onConflict: cmd.options.onConflict?.type ?? null,
                },
            };
        case 'items':
            return { ...cmd, filter: cmd.filter.type };
        case 'resolve':
            return { ...cmd, decision: cmd.decision.type };
        case 'set_settings':
            return {
                ...cmd,
                settings: {
                    ...cmd.settings,
                    verifyCopies: cmd.settings.verifyCopies.type,
                },
            };
        default:
            return cmd;
    }
}
