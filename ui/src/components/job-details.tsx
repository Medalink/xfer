import { Button } from 'signal-design/react';

import { baseName, formatBytes, formatDate, plural } from '../format';
import { acceptsDecisions } from '../job-words';
import type { ItemFilter, JobSummary } from '../protocol';
import { usePorts } from '../ports-context';
import { TIPS } from '../tips';
import { useItems } from '../use-items';
import { ProgressBar } from './progress-bar';
import { Tip } from './tip';

const CONFLICTS: ItemFilter = { type: 'conflicts' };
const FAILED: ItemFilter = { type: 'failed' };
const LIMIT = 50;

interface JobDetailsProps {
    job: JobSummary;
    onReview: () => void;
}

export function JobDetails({ job, onReview }: JobDetailsProps) {
    const { xfer } = usePorts();
    const conflicts = useItems(
        xfer,
        job.id,
        CONFLICTS,
        LIMIT,
        true,
        job.conflicts,
    );
    const failed = useItems(xfer, job.id, FAILED, LIMIT, true, job.filesFailed);

    return (
        <div className="job-details sd-regions">
            {job.active.length > 0 && (
                <section className="sd-region" aria-label="Files in flight">
                    <h3 className="sd-region-title">Files in flight</h3>
                    <ul className="job-files">
                        {job.active.map((file) => (
                            <li key={file.item}>
                                <div className="job-file-line">
                                    <span
                                        className="job-file-name"
                                        title={file.name}
                                    >
                                        {file.name}
                                    </span>
                                    <span className="tabular-nums text-fg-muted">
                                        {formatBytes(file.done)} of{' '}
                                        {formatBytes(file.size)}
                                    </span>
                                </div>
                                <ProgressBar
                                    label={`Progress of ${file.name}`}
                                    done={file.done}
                                    total={file.size}
                                    thin
                                />
                            </li>
                        ))}
                    </ul>
                </section>
            )}
            {job.conflicts > 0 && (
                <section className="sd-region" aria-label="Conflicts">
                    <h3 className="sd-region-title">
                        {plural(job.conflicts, 'conflict', 'conflicts')}
                    </h3>
                    <ul className="job-files">
                        {conflicts.items.map((item) => (
                            <li key={item.id} className="job-file-line">
                                <span
                                    className="job-file-name"
                                    title={item.rel}
                                >
                                    {item.rel}
                                </span>
                                <span className="tabular-nums text-fg-muted">
                                    {formatBytes(item.size)}
                                </span>
                            </li>
                        ))}
                    </ul>
                    {conflicts.total > conflicts.items.length && (
                        <p className="text-fg-muted">
                            and {conflicts.total - conflicts.items.length} more
                        </p>
                    )}
                    {acceptsDecisions(job) && (
                        <div>
                            <Tip text={TIPS.resolve}>
                                <Button size="sm" onClick={onReview}>
                                    Review conflicts
                                </Button>
                            </Tip>
                        </div>
                    )}
                </section>
            )}
            {job.filesFailed > 0 && (
                <section className="sd-region" aria-label="Failed files">
                    <h3 className="sd-region-title">
                        {plural(job.filesFailed, 'file failed', 'files failed')}
                    </h3>
                    <ul className="job-files">
                        {failed.items.map((item) => (
                            <li key={item.id}>
                                <div className="job-file-name" title={item.rel}>
                                    {item.rel}
                                </div>
                                <div className="text-danger">
                                    {item.error ?? 'Failed'}
                                </div>
                            </li>
                        ))}
                    </ul>
                    {failed.total > failed.items.length && (
                        <p className="text-fg-muted">
                            and {failed.total - failed.items.length} more
                        </p>
                    )}
                </section>
            )}
            <section className="sd-region" aria-label="Summary">
                <h3 className="sd-region-title">Summary</h3>
                <dl className="sd-kv sd-kv-plain job-summary">
                    <dt>From</dt>
                    <dd title={job.sources.join('\n')}>
                        {job.sources.map(baseName).join(', ')}
                    </dd>
                    <dt>To</dt>
                    <dd>{job.dest}</dd>
                    <dt>Started</dt>
                    <dd>{formatDate(job.createdAt)}</dd>
                    {job.finishedAt !== null && (
                        <>
                            <dt>Finished</dt>
                            <dd>{formatDate(job.finishedAt)}</dd>
                        </>
                    )}
                </dl>
            </section>
        </div>
    );
}
