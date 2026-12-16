
import { registerPlugin } from '@capacitor/core';

export interface EngineLauncherPlugin {
  start(): Promise<{ baseUrl: string }>;
  stop(): Promise<void>;
}

export const EngineLauncher = registerPlugin<EngineLauncherPlugin>('EngineLauncher');
