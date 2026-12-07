import type {
    DestinationGateway,
    IntegrationGateway,
    UpdateGateway,
} from '../ports';
import type { AppInfo, HookStatus, UpdateOffer } from '../protocol';
import { call } from './tauri';

export const tauriDestinationGateway: DestinationGateway = {
    pickFolder: () => call<string | null>('pick_folder'),
    recent: () => call<string[]>('recent_destinations'),
    remember: (path) => call<void>('remember_destination', { path }),
};

export const tauriIntegrationGateway: IntegrationGateway = {
    status: () => call<HookStatus[]>('integration_status'),
    install: () => call<void>('integration_install'),
    uninstall: () => call<void>('integration_uninstall'),
};

export const tauriUpdateGateway: UpdateGateway = {
    info: () => call<AppInfo>('app_info'),
    setTrack: (track) => call<void>('set_update_track', { track }),
    check: () => call<UpdateOffer | null>('update_check'),
    install: () => call<void>('update_install'),
};
