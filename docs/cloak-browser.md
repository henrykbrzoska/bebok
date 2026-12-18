# CloakBrowser backend (experimental)

Bebok can optionally launch CloakBrowser instead of the system
Chrome/Chromium for its browser tools. All `browser_*` tools, CDP control,
screenshots and frame streaming keep working; only the browser binary changes.

This backend is **experimental and opt-in**. It is not the default, and Bebok
never downloads, bundles or redistributes CloakBrowser. You install and license
it yourself from the vendor.

## Configuration

```json
{
  "browser": {
    "engine": "cloak",
    "cloak": {
      "executablePath": "/path/to/cloak",
      "extraArgs": []
    }
  }
}
```

- `browser.engine` defaults to `"system"`, which keeps the existing
  Chrome/Chromium behaviour unchanged.
- `browser.cloak.executablePath` is required when `engine` is `"cloak"`.
- `browser.cloak.extraArgs` are appended to CloakBrowser's own launch
  arguments. Cloak-specific flags are built separately; system Chrome flags
  such as `--disable-gpu` are not copied.
- `browser.display` (`headed`, `viewer`, `drawer`) keeps working.
- `browser.remote.*` keeps working: remote mode drives the user's own Chrome
  through the Bebok Companion extension and ignores `browser.engine`.

## License and activation

The license key is read **only** from the environment variable
`BEBOK_CLOAK_LICENSE_KEY`. Never put it in config, logs or events. Bebok does
not store or print the key and redacts it from launch errors.

You must install and license CloakBrowser yourself from its vendor.
Redistribution is not allowed, and Bebok does not redistribute it. Licensing
terms and activation steps are the vendor's; no vendor license text has been
verified in this repository. The pre-implementation compatibility spike could
not run because no installed, licensed binary was available.

## Limits and behaviour

- One isolated temporary profile per session, cleaned up on close, kill and
  reaper.
- Switching between headed and headless relaunches the browser.
- Concurrency limits are those of your CloakBrowser license.
- Persistent profiles, proxy, GeoIP and humanize are out of scope for this MVP.

## Anti-bot expectations

CloakBrowser does **not** guarantee bypassing CAPTCHA, Cloudflare or any other
anti-bot wall. `browser_solve_captcha` still requires human interaction in
headed mode. Never claim a guaranteed bypass.

## Compatibility status

The pre-implementation CDP compatibility spike was blocked: no installed
CloakBrowser or license was available. The integration is therefore
experimental and must be validated manually:

- system and Cloak browser round-trip;
- headed mode and `browser_solve_captcha`;
- viewer/drawer `browser.frame` streaming;
- several concurrent sessions;
- process restart and profile cleanup;
- Linux, Windows and macOS as supported.

Automated Cloak tests are skipped unless both
`BEBOK_CLOAK_TEST_EXECUTABLE` and `BEBOK_CLOAK_LICENSE_KEY` are set.

## Errors

- A missing binary or license key produces a clear error pointing at
  `browser.cloak.executablePath` or `BEBOK_CLOAK_LICENSE_KEY`.
- An unsupported platform produces an error.