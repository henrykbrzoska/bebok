import type { CapacitorConfig } from '@capacitor/cli';

const config: CapacitorConfig = {
  appId: 'dev.bebok.mobile',
  appName: 'Bebok',
  webDir: 'dist/bebok/browser',
  server: {
    // The webview loads the bundled app; the remote engine is chosen at runtime
    // on the connect screen (no fixed URL here).
    //
    // `http` (origin http://localhost) on purpose: the engine is a plain-HTTP
    // box on the LAN / Tailscale, and a https://localhost page cannot fetch it
    // at all (mixed content is blocked by the WebView). http://localhost is
    // still a secure context, so the camera/QR scanner keeps working, and the
    // origin already sits in the engine's CORS allow-list (cors.rs) - no
    // BEBOK_CORS needed on the engine. Pair with usesCleartextTraffic in
    // AndroidManifest.xml.
    androidScheme: 'http',
    cleartext: true, // allow http:// to a LAN engine
  },
};

export default config;
