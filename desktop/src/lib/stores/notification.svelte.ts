import { isPermissionGranted, requestPermission, sendNotification } from '@tauri-apps/plugin-notification';

export interface NotificationPayload {
  title: string;
  body: string;
  sound?: string;
  actionRequired?: boolean;
}

export const notifier = {
  /**
   * Safe notification trigger. Checks for Tauri environment and dynamically requests permissions.
   */
  async notify(payload: NotificationPayload): Promise<void> {
    try {
      // Guard against non-Tauri / browser fallback environments
      const isTauri = typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
      if (!isTauri) {
        console.warn('[Notifier] Not in a Tauri window environment, skipping native OS notification:', payload);
        return;
      }

      // Check / request permission
      let permissionGranted = await isPermissionGranted();
      if (!permissionGranted) {
        const permission = await requestPermission();
        permissionGranted = permission === 'granted';
      }

      if (permissionGranted) {
        sendNotification({
          title: payload.title,
          body: payload.body,
          sound: payload.sound
        });
      } else {
        console.warn('[Notifier] Desktop notification permission is denied.');
      }
    } catch (error) {
      console.error('[Notifier] Failed to dispatch native desktop notification:', error);
    }
  },

  /**
   * Notify that user input or approval is required (High Priority)
   */
  async notifyActionRequired(message: string): Promise<void> {
    await this.notify({
      title: '🚨 Blazer: Acción Requerida',
      body: message,
      sound: 'default',
      actionRequired: true
    });
  },

  /**
   * Notify that a long running task completed (Normal Priority)
   */
  async notifyTaskCompleted(message: string): Promise<void> {
    await this.notify({
      title: '✅ Blazer: Tarea Completada',
      body: message,
      sound: 'default'
    });
  }
};
