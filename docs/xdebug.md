# Xdebug (PHP debugging)

Bebok speaks DBGp, the Xdebug debugger protocol, the same way PhpStorm does.
The engine listens for Xdebug, keeps breakpoints per project, and maps server
paths to project files. The client gives you breakpoints in the Explorer
gutter plus a Debug window (frames, variables, watches, evaluate, output).
Agents get the same session through the `xdebug_*` tools.

## Turning it on

Settings → General → **Xdebug** (project scope, stored as the `xdebug` config
section):

| Field | Default | Meaning |
|---|---|---|
| `enabled` | `false` | Master switch: listener, Debug window and agent tools |
| `port` | `9003` | DBGp port Bebok listens on (Xdebug 3 default) |
| `bind` | `0.0.0.0` | Listen address; `0.0.0.0` so Docker containers can connect |
| `idekey` | empty | Accept only sessions with this IDE key (empty = any) |
| `break_at_first_line` | `false` | Pause on the first line of every request |
| `servers[]` | `[]` | Path mappings and optional SSH tunnel per server |

Then press **Listen** in the Debug window (Explorer → `Debug` button, or the
`Debug` panel in the chat drawer). Click a line number in a `.php` file to
toggle a breakpoint (Alt+click still opens the git change for that line).

Shortcuts while paused: **F9** resume, **F8** step over, **F7** step into,
**Shift+F8** step out.

## ddev / Docker

Xdebug runs inside the container and connects back to the host:

```ini
; .ddev/php/xdebug.ini (or the container's php.ini)
xdebug.mode=debug
xdebug.client_host=host.docker.internal
xdebug.client_port=9003
xdebug.start_with_request=trigger
```

`ddev xdebug on` sets most of this for you. Add a server with the mapping
`/var/www/html` → `.` (the project root). Start a request with the trigger
(`XDEBUG_TRIGGER=1` cookie or query parameter, or a browser "Xdebug helper"
extension).

```json
{
  "xdebug": {
    "enabled": true,
    "servers": [
      { "name": "ddev", "host": "https://myproject.ddev.site",
        "mappings": [{ "remote": "/var/www/html", "local": "." }] }
    ]
  }
}
```

## Remote server via SSH tunnel

When the PHP server cannot reach your machine directly, give the server an SSH
tunnel. While Bebok listens it runs
`ssh -N -R <remote_port>:127.0.0.1:<port> <target>` (with BatchMode, so key
or agent authentication is needed), and Xdebug on the server connects to its
own loopback:

```ini
xdebug.mode=debug
xdebug.client_host=127.0.0.1
xdebug.client_port=9003   ; = tunnel.remote_port
xdebug.start_with_request=trigger
```

```json
{
  "xdebug": {
    "enabled": true,
    "servers": [
      { "name": "dev4", "host": "https://dev4.example.com",
        "mappings": [{ "remote": "/home/app/www", "local": "." }],
        "tunnel": { "enabled": true, "target": "user@dev4.example.com",
                    "remote_port": 9003, "identity_file": "~/.ssh/id_ed25519" } }
    ]
  }
}
```

The tunnel state (`starting` / `up` / `failed`) is shown in the Debug window.
If several people debug on one server, give each person a different
`remote_port`. On the server, `GatewayPorts` is not needed because Xdebug
connects to `127.0.0.1`.

## Path mappings

Each mapping translates between the server path (`remote`, absolute) and a
project path (`local`, relative to the project root or absolute). The
longest matching prefix wins. When no server has mappings, paths are taken
as local paths. A frame that does not map into the project is shown as
"not mapped" with its server path.

## Agent tools

Registered only while `xdebug.enabled`:

- `xdebug_status`: listener, sessions and paused location with source context
- `xdebug_breakpoint`: set / remove / list / clear
- `xdebug_control`: listen, stop_listening, wait (for a break), run, step_over / step_into / step_out, stop, detach
- `xdebug_inspect`: stack, contexts, variables, a single property
- `xdebug_eval`: evaluate a PHP expression in the paused frame

`xdebug_status` and `xdebug_inspect` are read-only and allowed in the `ask` and
`plan` agents.

## API

REST under `/xdebug/*` (all with `?directory=`): see the doc comment at the
top of `engine/crates/bebok-server/src/routes/xdebug.rs`. SSE events
`xdebug.*`: see `engine/crates/bebok-core/src/event.rs`.
