/**
 * Mobile (Capacitor/Android) notifications bridge (WP-3).
 *
 * Maps the global SSE stream to native local notifications:
 *   - `permission.asked`        -> notification with Allow / Deny actions
 *   - `task.ended`              -> silent notification (only when app hidden)
 *   - `message.updated`         -> silent notification, throttled (app hidden)
 *
 * The Allow / Deny action buttons call `EngineClient.resolvePermission()` (the
 * same `POST /session/{id}/permission/{requestID}` the in-app popup uses) and
 * then publish a local `permission.resolved` on `EventsStore`, so the in-app
 * popup drops the ask immediately even if the SSE frame lags behind.
 *
 * Foreground service: `ConnectionService` (custom Capacitor plugin) keeps the
 * process - and therefore the WebView + SSE connection - alive with the screen
 * off. Without it Android Doze freezes/kills the WebView and `GET /event`
 * stops delivering events, so no permission notification could ever fire.
 *
 * Only active inside the Capacitor shell (`EngineClient.isCapacitor`); in
 * browser and Tauri mode `start()` is a no-op. Modules are loaded dynamically
 * so the shared bundle never touches Capacitor APIs outside mobile.
 */

import { Injectable, inject } from '@angular/core';
import type {
  ActionPerformed,
  LocalNotificationSchema,
  LocalNotificationsPlugin,
} from '@capacitor/local-notifications';

import { EngineClient } from './engine-client.service';
import { EngineEvent } from './engine.dtos';
import { EventsStore } from './events.store';
import { I18nService } from '../i18n/i18n.service';

/** Android channels: permission asks are loud, background info is silent. */
const CHANNEL_PERMISSIONS = 'bebok-permissions';
const CHANNEL_SILENT = 'bebok-silent';
/** Action type registered once; carries the Allow / Deny buttons. */
const ACTION_TYPE_PERMISSION = 'BEBOK_PERMISSION';
/** Throttle for `message.updated` (fires many times per turn). */
const MESSAGE_NOTIFY_THROTTLE_MS = 5_000;
/** Throttle for `task.ended` per task. */
const TASK_NOTIFY_THROTTLE_MS = 2_000;

/** Stable positive 32-bit Android notification id derived from a string key. */
export function notificationId(key: string): number {
  let hash = 2166136261;
  for (let i = 0; i < key.length; i += 1) {
    hash ^= key.charCodeAt(i);
    hash = Math.imul(hash, 16777619);
  }
  // Keep clear of the foreground-service notification id (4201) and 0.
  return ((hash >>> 0) % 1_900_000_000) + 100_000;
}

function optionalString(value: unknown): string | undefined {
  return typeof value === 'string' && value.length > 0 ? value : undefined;
}

@Injectable({ providedIn: 'root' })
export class MobileNotificationsService {
  private readonly engine = inject(EngineClient);
  private readonly events = inject(EventsStore);
  private readonly i18n = inject(I18nService);

  private local: LocalNotificationsPlugin | null = null;
  private started = false;
  private unsubscribe: (() => void) | null = null;
  private readonly listenerHandles: Array<() => Promise<void> | void> = [];
  private readonly lastNotifiedAt = new Map<string, number>();

  /** True while the service is active (mobile shell only). */
  get active(): boolean {
    return this.started;
  }

  /**
   * Request notification permission, create channels, register the action
   * listener and start the "Bebok connected" foreground service. Safe to call
   * from the root component on every platform (no-op outside Capacitor).
   */
  async start(): Promise<void> {
    if (this.started || !this.engine.isCapacitor) {
      return;
    }
    this.started = true;
    try {
      const { LocalNotifications } = await import('@capacitor/local-notifications');
      this.local = LocalNotifications;

      await this.setupChannels(LocalNotifications);
      await this.registerActions(LocalNotifications);

      // Ask for the notification permission on first mobile start (Android 13+
      // shows the system dialog here; older versions grant it silently).
      try {
        const status = await LocalNotifications.checkPermissions();
        if (status.display !== 'granted') {
          await LocalNotifications.requestPermissions();
        }
      } catch (err) {
        console.warn('notification permission request failed', err);
      }

      const actionHandle = await LocalNotifications.addListener(
        'localNotificationActionPerformed',
        (action) => void this.onActionPerformed(action),
      );
      this.listenerHandles.push(() => actionHandle.remove());

      this.unsubscribe = this.events.onEvent((event) => void this.onEvent(event));
      await this.startForegroundService();
    } catch (err) {
      console.error('mobile notifications setup failed', err);
      this.started = false;
    }
  }

  /** Tear down listeners and stop the foreground service (app teardown). */
  async stop(): Promise<void> {
    if (!this.started) {
      return;
    }
    this.started = false;
    this.unsubscribe?.();
    this.unsubscribe = null;
    for (const remove of this.listenerHandles.splice(0)) {
      try {
        await remove();
      } catch {
        /* plugin already gone */
      }
    }
    this.local = null;
    try {
      const { Capacitor } = await import('@capacitor/core');
      if (Capacitor.getPlatform() === 'android') {
        const { ConnectionService } = await import('./connection-service');
        await ConnectionService.stop();
      }
    } catch {
      /* foreground service not available */
    }
  }

  private async setupChannels(plugin: LocalNotificationsPlugin): Promise<void> {
    try {
      await plugin.createChannel({
        id: CHANNEL_PERMISSIONS,
        name: this.i18n.t('notif.channelPermissions'),
        description: this.i18n.t('notif.channelPermissionsDesc'),
        importance: 4,
        vibration: true,
        visibility: 1,
      });
      // Importance 1 (MIN) + no vibration = silent, no heads-up popup.
      await plugin.createChannel({
        id: CHANNEL_SILENT,
        name: this.i18n.t('notif.channelSilent'),
        description: this.i18n.t('notif.channelSilentDesc'),
        importance: 1,
        vibration: false,
        visibility: 1,
      });
    } catch {
      // Channels are Android-only; on iOS the call is unavailable.
    }
  }

  private async registerActions(plugin: LocalNotificationsPlugin): Promise<void> {
    await plugin.registerActionTypes({
      types: [
        {
          id: ACTION_TYPE_PERMISSION,
          actions: [
            { id: 'allow', title: this.i18n.t('perm.allow'), foreground: false },
            { id: 'deny', title: this.i18n.t('perm.deny'), destructive: true, foreground: false },
          ],
        },
      ],
    });
  }

  /**
   * Start the "Bebok connected" foreground service on Android. See
   * `connection-service.ts` / `ConnectionService.java` for why the WebView
   * cannot keep the SSE stream alive on its own under Doze.
   */
  private async startForegroundService(): Promise<void> {
    try {
      const { Capacitor } = await import('@capacitor/core');
      if (Capacitor.getPlatform() !== 'android') {
        return;
      }
      const { ConnectionService } = await import('./connection-service');
      await ConnectionService.start({
        title: this.i18n.t('notif.fgsTitle'),
        text: this.i18n.t('notif.fgsText'),
      });
    } catch (err) {
      console.warn('foreground service unavailable', err);
    }
  }

  private async onEvent(event: EngineEvent): Promise<void> {
    switch (event.type) {
      case 'permission.asked':
        await this.notifyPermissionAsked(event);
        break;
      case 'permission.resolved': {
        const requestID = optionalString(event.properties?.['requestID']);
        if (requestID) {
          await this.cancel(notificationId(`perm:${requestID}`));
        }
        break;
      }
      case 'task.ended':
        await this.notifySilent('task', event);
        break;
      case 'message.updated':
        await this.notifySilent('message', event);
        break;
      default:
        break;
    }
  }

  private async notifyPermissionAsked(event: EngineEvent): Promise<void> {
    const plugin = this.local;
    if (!plugin) {
      return;
    }
    const props = event.properties;
    const requestID = optionalString(props?.['requestID']);
    if (!requestID || !event.sessionID) {
      return;
    }
    const toolName = optionalString(props?.['toolName']) ?? '?';
    const agent = optionalString(props?.['agent']) ?? 'code';
    const pattern = optionalString(props?.['pattern']) ?? '';
    const alias = optionalString(props?.['sessionAlias']);
    const title = this.i18n.t('notif.permissionTitle', { tool: toolName });
    const hint = alias
      ? this.i18n.t('notif.permissionBodySubagent', { agent, tool: toolName, alias })
      : this.i18n.t('notif.permissionBody', { agent, tool: toolName });
    const body = pattern ? `${hint}\n${pattern}` : hint;
    try {
      await plugin.schedule({
        notifications: [
          {
            id: notificationId(`perm:${requestID}`),
            title,
            body,
            channelId: CHANNEL_PERMISSIONS,
            actionTypeId: ACTION_TYPE_PERMISSION,
            autoCancel: false,
            ongoing: true,
            extra: {
              kind: 'permission',
              requestID,
              sessionID: event.sessionID,
              directory: event.directory,
            },
          },
        ],
      });
    } catch (err) {
      console.error('permission notification failed', err);
    }
  }

  /**
   * Silent background notification for `task.ended` / `message.updated`. Only
   * fires while the app is in the background (the user is looking at the
   * screen otherwise) and throttles bursts per key.
   */
  private async notifySilent(kind: 'task' | 'message', event: EngineEvent): Promise<void> {
    const plugin = this.local;
    if (!plugin) {
      return;
    }
    if (typeof document !== 'undefined' && document.visibilityState === 'visible') {
      return;
    }
    const now = Date.now();
    const key = kind === 'task' ? `task:${optionalString(event.properties?.['taskID']) ?? event.sessionID}` : 'message';
    const throttle = kind === 'task' ? TASK_NOTIFY_THROTTLE_MS : MESSAGE_NOTIFY_THROTTLE_MS;
    const last = this.lastNotifiedAt.get(key) ?? 0;
    if (now - last < throttle) {
      return;
    }
    this.lastNotifiedAt.set(key, now);

    let title = this.i18n.t('notif.messageTitle');
    let body = this.i18n.t('notif.messageBody');
    if (kind === 'task') {
      const taskID = optionalString(event.properties?.['taskID']) ?? '?';
      const status = optionalString(event.properties?.['status']) ?? 'completed';
      title = this.i18n.t('notif.taskEndedTitle');
      if (status === 'failed' || status === 'error') {
        body = this.i18n.t('notif.taskEndedFailed', { task: taskID });
      } else if (status === 'aborted') {
        body = this.i18n.t('notif.taskEndedAborted', { task: taskID });
      } else {
        body = this.i18n.t('notif.taskEndedDone', { task: taskID });
      }
    }
    try {
      await plugin.schedule({
        notifications: [
          {
            id: notificationId(`${key}:${Math.floor(now / 1000)}`),
            title,
            body,
            channelId: CHANNEL_SILENT,
            autoCancel: true,
            extra: { kind, sessionID: event.sessionID, directory: event.directory },
          },
        ],
      });
    } catch (err) {
      console.error('silent notification failed', err);
    }
  }

  /** Allow / Deny tapped on a permission notification. */
  private async onActionPerformed(action: ActionPerformed): Promise<void> {
    const actionId = action.actionId;
    if (actionId !== 'allow' && actionId !== 'deny') {
      return;
    }
    const extra = (action.notification.extra ?? {}) as Record<string, unknown>;
    if (extra['kind'] !== 'permission') {
      return;
    }
    const requestID = optionalString(extra['requestID']);
    const sessionID = optionalString(extra['sessionID']);
    const directory = optionalString(extra['directory']) ?? '';
    if (!requestID || !sessionID) {
      return;
    }
    const decision: 'allow' | 'deny' = actionId === 'allow' ? 'allow' : 'deny';

    await this.cancel(action.notification.id);
    try {
      await this.engine.resolvePermission(sessionID, requestID, { decision, always: false });
      // Refresh the in-app popup right away (the engine also emits
      // `permission.resolved` over SSE; the popup dedupes by requestID).
      this.events.publishLocal({
        type: 'permission.resolved',
        directory,
        sessionID,
        properties: {
          requestID,
          decision,
          always: false,
          allowed: decision === 'allow',
        },
      });
    } catch (err) {
      console.error('notification permission decision failed', err);
    }
  }

  private async cancel(id: number): Promise<void> {
    const plugin = this.local;
    if (!plugin) {
      return;
    }
    try {
      await plugin.cancel({ notifications: [{ id }] });
    } catch {
      /* notification already gone */
    }
  }
}

/** Re-exported for tests / diagnostics. */
export type { LocalNotificationSchema };
