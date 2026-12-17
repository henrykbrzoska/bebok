/**
 * Capacitor bridge to the Android foreground service `ConnectionService`
 * (WP-3 mobile client).
 *
 * Why a foreground service: on Android the system suspends (and eventually
 * kills) a backgrounded app's WebView under Doze / app-standby. A timer or a
 * periodic background task (WorkManager etc.) cannot keep a persistent SSE
 * (`GET /event`) socket open - the process is frozen and the socket dies.
 * Only a foreground service with an ongoing notification keeps the process
 * alive with the screen off, so the SSE stream stays connected and
 * `permission.asked` can raise a notification.
 *
 * The native side lives in
 * `android/app/src/main/java/dev/bebok/mobile/ConnectionServicePlugin.java`
 * (`ConnectionService`). On other platforms (browser, Tauri, iOS) the plugin
 * is absent - callers guard on `EngineClient.isCapacitor` and swallow errors.
 */

import { registerPlugin } from '@capacitor/core';

export interface ConnectionServicePlugin {
  /** Start (or update) the ongoing "Bebok connected" foreground service. */
  start(options: { title?: string; text?: string }): Promise<void>;
  /** Stop the foreground service. */
  stop(): Promise<void>;
  /** Whether the service is currently running. */
  isRunning(): Promise<{ running: boolean }>;
}

export const ConnectionService = registerPlugin<ConnectionServicePlugin>('ConnectionService');
