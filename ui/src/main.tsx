import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { ToastProvider } from 'signal-design/react';

import './styles/app.css';
import { App } from './app';
import {
    tauriDestinationGateway,
    tauriIntegrationGateway,
    tauriUpdateGateway,
} from './native/app-gateways';
import { tauriDropGateway } from './native/drop-gateway';
import { tauriXferGateway } from './native/xfer-gateway';
import type { Ports } from './ports';

const root = document.getElementById('root');

if (!root) {
    throw new Error('index.html is missing the #root element');
}

const ports: Ports = {
    xfer: tauriXferGateway,
    drops: tauriDropGateway,
    destinations: tauriDestinationGateway,
    integration: tauriIntegrationGateway,
    updates: tauriUpdateGateway,
};

createRoot(root).render(
    <StrictMode>
        <ToastProvider>
            <App ports={ports} />
        </ToastProvider>
    </StrictMode>,
);
