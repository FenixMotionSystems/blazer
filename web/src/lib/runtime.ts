export type AppHost = 'web' | 'tauri';

export const APP_HOST: AppHost = import.meta.env.PUBLIC_BLAZER_HOST === 'tauri' ? 'tauri' : 'web';

export const SUPPORTS_DIRECT_PROVIDER = APP_HOST !== 'web';
