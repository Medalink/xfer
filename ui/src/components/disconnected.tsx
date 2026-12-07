import { ProgressBar } from './progress-bar';

export function Disconnected() {
    return (
        <div className="disconnected" role="status">
            <p className="disconnected-title">Starting the transfer service…</p>
            <ProgressBar
                label="Starting the transfer service"
                done={0}
                total={0}
                unknown
            />
        </div>
    );
}
