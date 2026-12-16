import type { CapacitorConfig } from '@capacitor/cli';

const config: CapacitorConfig = {
  appId: 'dev.bebok.mobile',
  appName: 'Bebok',
  webDir: 'dist/bebok/browser',
  server: {
    androidScheme: 'https',
    cleartext: true,
  },
};

export default config;
