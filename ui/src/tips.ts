import type { JobAction } from './job-words';
import type { Decision } from './protocol';

export const ACTION_TIPS: Record<JobAction, string> = {
    pause: 'Stop after the current chunk. Resume continues where it left off',
    resume: 'Continue where this transfer stopped',
    cancel: 'Stop this transfer and delete its unfinished files. Finished files stay',
    retry_now:
        'Check the destination again now instead of waiting for the next try',
    start_now:
        'Start now, alongside the transfer that is using the same destination',
    retry_failed:
        'Copy the files that failed again. Finished files are left alone',
    remove: 'Remove this entry from the list. No files are touched',
};

export const DECISION_TIPS: Record<Decision['type'], string> = {
    keep_both:
        'Copy the incoming file next to the old one as "name (2)". Nothing is overwritten',
    overwrite:
        'Replace the file at the destination with the incoming one, once the new copy is complete',
    skip: 'Leave the file at the destination as it is and do not copy the incoming one',
    overwrite_if_newer:
        'Replace the file at the destination only if the incoming one is newer. Otherwise skip it',
};

export const TIPS = {
    pauseAll: 'Pause every transfer that is queued, running or waiting',
    resumeAll: 'Resume every paused transfer',
    settings: 'Copy options, file manager integration and updates',
    showDetails:
        'Show the files in flight, conflicts, failed files and a summary',
    hideDetails: 'Hide the files in flight, conflicts and summary',
    resolve:
        'Choose what happens to the files that already exist at the destination',
    transferKind:
        'Copy leaves the originals where they are. Move deletes each source file after its copy is verified',
    chooseFolder: 'Pick the folder to copy or move into',
    startCopy: 'Start the copy into the chosen folder',
    startMove:
        'Start the move into the chosen folder. Each source file is deleted after its copy is verified',
    closePrompt: 'Close without copying anything',
} as const;
