const BYTE_UNITS = ['B', 'KB', 'MB', 'GB', 'TB', 'PB'];

/** 1 536 000 becomes `{ value: "1.54", unit: "MB" }`; decimal units, like the NAS and the OS file manager report them. */
export function splitBytes(bytes: number): { value: string; unit: string } {
    let value = Math.max(0, bytes);
    let unit = 0;

    while (value >= 1000 && unit < BYTE_UNITS.length - 1) {
        value /= 1000;
        unit += 1;
    }

    const digits = unit === 0 || value >= 100 ? 0 : value >= 10 ? 1 : 2;

    return { value: value.toFixed(digits), unit: BYTE_UNITS[unit] ?? 'B' };
}

export function formatBytes(bytes: number): string {
    const { value, unit } = splitBytes(bytes);

    return `${value} ${unit}`;
}

export function formatRate(bytesPerSecond: number): string {
    return `${formatBytes(bytesPerSecond)}/s`;
}

/** 93 661 seconds becomes "1 d 2 h"; two units at most. */
export function formatDuration(seconds: number): string {
    const total = Math.max(0, Math.round(seconds));
    const days = Math.floor(total / 86_400);
    const hours = Math.floor((total % 86_400) / 3600);
    const minutes = Math.floor((total % 3600) / 60);
    const secs = total % 60;

    if (days > 0) {
        return `${days} d ${hours} h`;
    }

    if (hours > 0) {
        return `${hours} h ${minutes} min`;
    }

    if (minutes > 0) {
        return `${minutes} min ${secs} s`;
    }

    return `${secs} s`;
}

export function formatCount(count: number): string {
    return count.toLocaleString();
}

const dayFormat = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' });
const timeFormat = new Intl.DateTimeFormat(undefined, { timeStyle: 'short' });
const dateFormat = new Intl.DateTimeFormat(undefined, {
    dateStyle: 'medium',
    timeStyle: 'short',
});

/** `timestamp` is Unix milliseconds, the unit of every time on the wire. */
export function formatDate(timestamp: number): string {
    return dateFormat.format(new Date(timestamp));
}

export function formatDay(timestamp: number): string {
    return dayFormat.format(new Date(timestamp));
}

export function formatTime(timestamp: number): string {
    return timeFormat.format(new Date(timestamp));
}

/** The last path segment, whichever separator the path uses. */
export function baseName(path: string): string {
    const trimmed = path.replace(/[\\/]+$/, '');
    const cut = Math.max(trimmed.lastIndexOf('\\'), trimmed.lastIndexOf('/'));

    return cut >= 0 ? trimmed.slice(cut + 1) || trimmed : trimmed;
}

export function folderOf(path: string): string {
    const trimmed = path.replace(/[\\/]+$/, '');
    const cut = Math.max(trimmed.lastIndexOf('\\'), trimmed.lastIndexOf('/'));

    return cut > 0 ? trimmed.slice(0, cut) : '';
}

/** `D:\Media\Films\2026\Trips\Spain` becomes `D:\…\2026\Trips\Spain` when it is too long: the root and as many trailing folders as fit. */
export function shortenPath(path: string, max = 44): string {
    if (path.length <= max) {
        return path;
    }

    const separator = path.includes('\\') ? '\\' : '/';
    const parts = path.split(/[\\/]+/).filter((part) => part !== '');
    const root = (path.startsWith('/') ? separator : '') + (parts[0] ?? '');
    const tail: string[] = [];
    let length = root.length + 2;

    for (const part of parts.slice(1).reverse()) {
        if (length + part.length + 1 > max && tail.length > 0) {
            break;
        }

        tail.unshift(part);
        length += part.length + 1;
    }

    return tail.length === parts.length - 1
        ? path
        : [root, '…', ...tail].join(separator);
}

export function percent(done: number, total: number): number {
    return total > 0 ? Math.min(100, (done / total) * 100) : 0;
}

export function plural(count: number, one: string, many: string): string {
    return `${formatCount(count)} ${count === 1 ? one : many}`;
}
