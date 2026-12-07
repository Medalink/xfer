import js from '@eslint/js';
import prettier from 'eslint-config-prettier/flat';
import reactHooks from 'eslint-plugin-react-hooks';
import globals from 'globals';
import typescript from 'typescript-eslint';

const tauriPattern = {
    group: ['@tauri-apps/*'],
    message:
        'Reach Rust through a port in src/ports; only src/native may import Tauri.',
};

const nativePattern = {
    group: ['**/native', '**/native/**'],
    message:
        'Receive adapters as ports; only src/main.tsx wires src/native into the app.',
};

const networkGlobals = ['fetch', 'XMLHttpRequest', 'WebSocket', 'EventSource'];

/** @type {import('eslint').Linter.Config[]} */
export default [
    { ignores: ['dist'] },
    js.configs.recommended,
    reactHooks.configs.flat['recommended-latest'],
    ...typescript.configs.recommended,
    {
        languageOptions: {
            globals: globals.browser,
        },
        rules: {
            '@typescript-eslint/consistent-type-imports': [
                'error',
                { prefer: 'type-imports', fixStyle: 'separate-type-imports' },
            ],
        },
    },
    {
        files: ['scripts/**/*.mjs'],
        languageOptions: { globals: globals.node },
    },
    {
        files: ['src/**/*.{ts,tsx}'],
        ignores: ['src/native/**'],
        rules: {
            'no-restricted-globals': [
                'error',
                ...networkGlobals.map((name) => ({
                    name,
                    message:
                        'Network access belongs to the Rust core behind a port; only src/native may reach it.',
                })),
            ],
            'no-restricted-imports': [
                'error',
                { patterns: [tauriPattern, nativePattern] },
            ],
        },
    },
    {
        files: ['src/main.tsx'],
        rules: {
            'no-restricted-imports': ['error', { patterns: [tauriPattern] }],
        },
    },
    prettier,
];
