// Fails on styling that signal-design replaced: the old palette and type tokens,
// utility classes that no longer generate, hard-coded hues, shadows, gradients and
// rounded corners. Run through `pnpm lint`.
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import process from 'node:process';

const rules = [
    [
        /\b(?:text|bg|border|ring|decoration|fill|stroke|from|to|via|outline|divide|placeholder)-(?:ink|surface)-\d/,
        'removed palette step (use canvas, surface, raised, fg, fg-muted, fg-subtle, line)',
    ],
    [
        /\b(?:bg|border|text|ring|decoration|divide)-(?:white|black)\b/,
        'raw white or black (use a semantic role)',
    ],
    [
        /\b(?:text|bg|border)-(?:primary-text|primary-hover|manuscript(?:-dim)?)\b/,
        'removed role',
    ],
    [
        /\b(?:text|bg|border|ring|decoration)-(?:ai|link|link-hover)\b/,
        'removed role',
    ],
    [
        /\b(?:text|bg|border|ring|decoration)-primary\/\d/,
        'primary is the one solid button, never a tint',
    ],
    [/\btext-3xs\b/, 'removed type step'],
    [
        /\b(?:text|bg|border|ring|decoration|fill|stroke)-(?:cyan|green|pink|orange|amber|violet|red|blue|purple|yellow|teal|indigo|rose|emerald|sky|lime|fuchsia)(?:-|\b)/,
        'raw hue (use success, danger, warning, pending, accent, extra)',
    ],
    [/\[#[0-9a-f]{3,8}\]|#[0-9a-f]{6}\b/i, 'hard-coded color'],
    [/\bdark:/, 'theme variants (signal themes through tokens)'],
    [/\brounded(?:-[a-z0-9]+)?\b|border-radius/, 'radius comes from signal'],
    [/\bshadow(?:-[a-z0-9[\]_.,()-]+)?\b|box-shadow/, 'signal is flat'],
    [
        /\bbg-gradient|(?<![\w-])(?:from|via|to)-(?:transparent|current|\[|[a-z]+-\d{2,3})|linear-gradient|radial-gradient/,
        'signal has no gradients',
    ],
    [
        /\banimate-(?:reveal|draw|grow|caret|caret-peer|roam)\b/,
        'removed animation',
    ],
    [
        /--color-(?:surface|ink|manuscript|primary|link|ai|collab)/,
        'removed token (use --sd-*)',
    ],
    [/var\(--color-/, 'use --sd-* variables'],
    [
        /--(?:line-subtle|line-strong|tint-[a-z-]+|card-accent|select-caret)\b/,
        'removed token',
    ],
];

const ignored = [/\.test\.tsx?$/, /\/test-support\//];
const files = [];

const walk = (directory) => {
    for (const name of readdirSync(directory)) {
        const path = join(directory, name);

        if (statSync(path).isDirectory()) {
            walk(path);
        } else if (
            /\.(?:tsx?|css)$/.test(name) &&
            !ignored.some((pattern) => pattern.test(path.replaceAll('\\', '/')))
        ) {
            files.push(path);
        }
    }
};

walk('src');

const failures = [];

for (const file of files) {
    readFileSync(file, 'utf8')
        .split('\n')
        .forEach((rawLine, index) => {
            const line = rawLine.replace(
                /box-shadow:\s*none\s*(?:!important\s*)?(?=;|\}|$)/g,
                '',
            );

            for (const [pattern, reason] of rules) {
                const match = line.match(pattern);

                if (match) {
                    failures.push(
                        `${file}:${index + 1}: ${match[0]} - ${reason}`,
                    );
                }
            }
        });
}

if (failures.length > 0) {
    console.error(failures.join('\n'));
    console.error(`\n${failures.length} signal-design violations`);
    process.exit(1);
}

console.log(`signal-design: ${files.length} files clean`);
