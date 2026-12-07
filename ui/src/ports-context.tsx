import { createContext, useContext } from 'react';

import type { Ports } from './ports';

const PortsContext = createContext<Ports | null>(null);

export const PortsProvider = PortsContext.Provider;

export function usePorts(): Ports {
    const ports = useContext(PortsContext);

    if (ports === null) {
        throw new Error('PortsProvider is missing');
    }

    return ports;
}
