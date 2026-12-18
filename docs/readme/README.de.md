# Bebok

[English](../../README.md) · [Polski](README.pl.md) · **Deutsch** ·
[Español](README.es.md) · [Français](README.fr.md) ·
[Italiano](README.it.md) · [Português](README.pt.md) ·
[Українська](README.uk.md) · [हिन्दी](README.hi.md) ·
[日本語](README.ja.md) · [한국어](README.ko.md) ·
[中文](README.zh.md)

> Diese Übersetzung umfasst Beschreibung, Funktionen und Schnellstart.
> Konfiguration, Provider-Liste, Umgebungsvariablen und Entwicklerhinweise
> stehen im [englischen README](../../README.md).

Bebok ist ein lokaler KI-Coding-Agent mit eingebauter IDE: Eine Rust-Engine führt Agent, Tools, Berechtigungen und Sub-Agenten auf deinem Rechner aus und spricht nur mit den LLM-Providern, die du konfigurierst.

## Funktionen auf einen Blick

| Funktion | Was sie tut |
|---|---|
| Agent und Presets | Das Modell wählt die Tools selbst; Presets `code` / `ask` / `plan` / `debug` / `orchestrator` plus eigene Agenten. |
| Multi-Agent | Ein Orchestrator delegiert an eine Flotte von Sub-Agenten mit Parallelitätslimit und Watchdog. |
| Einstellbare Autonomie | Von nur lesend über allow / ask / deny-Regeln bis zu vollem YOLO. |
| Rückfragen im Dialog | Ist eine Anfrage unklar, stellt der Agent bis zu 4 Multiple-Choice-Fragen in einem Popup statt zu raten (auch CLI-Agenten); Antworten bleiben im Verlauf. |
| Beliebiges Modell | 12 eingebaute Provider, models.dev-Katalog, Kostenerfassung. |
| CLI-Agenten | Claude Code, Codex, Copilot CLI, Grok und WorkBuddy als Provider, kontrolliert durch Bebok-Hooks. |
| Browser | Chromium über CDP, Captcha-Übergabe an dich, Steuerung deines eigenen Browsers per Erweiterung. |
| Code-Wissen | Volltext-Codeindex, AST-Abfragen, Abhängigkeitsgraph. |
| Dokumente | PDF, Office, ODT, RTF und EPUB als Text lesen. |
| MCP und SSH | Nutzt MCP-Server und ist selbst einer; persistente SSH-Shells. |
| IDE | Explorer, Git-Panel, Terminals, Xdebug, Änderungsverfolgung mit Rückgängig. |
| Teilen | Link oder QR-Code, Gäste folgen live, Datei-Sperren. |
| Zeitpläne und Batch | Wiederkehrende Prompts; günstigere Jobs über die OpenRouter Batch API. |

## Funktionen

### Chat
- Jeder Tool-Aufruf ist eine Zeile; aufeinanderfolgende reine Tool-Runden werden
  zu einer Gruppe mit summiertem In/Out-Verbrauch zusammengefasst.
- Sicherheitspunkte pro Tool-Aufruf (`safe` / `caution` / `dangerous` /
  `uncategorized`) mit Legende.
- Kontextanzeige, Schaltfläche „Compact context“ und automatische Kompaktierung bei 85 %.
- Intelligente Dateilinks und Zeilenverweise (`a.rs:23`, `Foo.cs(23,5)`,
  `a.py#L23`, ...), die sich in Preview oder Editor öffnen.
- Kopier-Schaltflächen für Codeblöcke, Befehle, Pfade und Nachrichten.
- `ask_user`: Der Agent stellt Multiple-Choice-Fragen, statt zu raten.
- Anhänge: Bilder für Vision-Modelle, Textdateien und Dokumente (PDF, Word,
  Excel, PowerPoint, ODT, EPUB, RTF).
- Thinking-Stufe pro Sitzung und eine geführte Tour beim ersten Start.

### Explorer (eingebaute IDE)
- Gitignore-bewusster Baum mit Project- / Changes-Ansicht.
- Editor mit Ctrl+S, Go to Definition und Go to File.
- Fuzzy-Autovervollständigung (`gtUsr` findet `getUser`) mit Signaturen.
- Find in Files nach Code-Index sortiert, optional auf gewählte Ordner beschränkt.
- Git-Gutter, Dateihistorie und Blame-Spalte.
- PDF- und Office-Dateien als lesbarer Text.
- **Xdebug** (PHP): Breakpoints, Schritte, Call-Stack, Variablen, Watches,
  Pfad-Mappings für ddev / Docker und SSH-Tunnel. Siehe [docs/xdebug.md](../xdebug.md).

### Panels (rechte Seitenleiste, Mehrfachauswahl)
- **Session** - Tokens, Cache, Kosten, Sub-Agenten, Modelle, MCP-Server, Skills.
- **Git** - staged / unstaged / untracked, Branches mit ahead/behind, Log mit Diff,
  Commit (amend), Reset, Stash, Checkout, Cherry-Pick, Fetch / Pull / Push, Branch-Graph.
- **Explorer**, **Terminal** (Engine-PTYs + Hintergrundprozesse), **Agents**
  (Live-Transkript der Sub-Agenten), **Changes** (Diff und Revert), **Preview**
  (Markdown), **Browser**, **Batch**, **Debug**.

### Agenten & Verifikation
- Presets und eigene Agenten als `*.md`-Dateien (Hot Reload).
- Delegation über `fleet` an die konfigurierte Flotte, mit Parallelitätslimit,
  Überwachung (`task_status` / `task_wait` / `task_cancel` / `task_report`) und
  einem Watchdog, der festgefahrene Sub-Agenten neu startet.
- Autonome Frontend-Verifikation mit `Status: PASS` / `FAIL`-Gate; Build- &
  Test-Richtlinie (`auto` / `ask` / `off`).
- Browser-Tools (Chrome/Edge/Chromium über CDP), `browser_solve_captcha`,
  Hintergrund-`bash` mit Bereitschaftsprüfung, persistente `ssh`-Sitzungen,
  geplante Prompts, OpenRouter-Batch-Jobs.

### CLI-Agenten
- Claude Code, OpenAI Codex CLI, Grok Build und GitHub Copilot CLI als Provider
  (`claude-cli/sonnet`, `codex-cli/<model>`, `copilot-cli/auto`).
- Erkennung und Test unter Einstellungen > Providers; verwaltete Profile
  erzwingen Beboks Berechtigungen über Hooks und stellen Beboks Tools als MCP-Server bereit.
- Standardmäßig nur lesend; `bypassPermissions` wird nie verwendet.
  Details: [docs/cli-agents.md](../cli-agents.md).

### Sitzungsfreigabe & Zusammenarbeit
- Einladungslink mit QR-Code (Ablaufzeit, Gastfreigabe, Widerruf) über einen ngrok-Tunnel.
- Gäste folgen im Browser oder in Bebok (`bebok://join/...`).
- „Let guests collaborate“: Anwesenheit, Dateisperren, Host/Gast-Chat und
  Verhandlung, wenn zwei Agenten dieselbe Datei wollen.
- Der Link ist öffentlich - teilen Sie keine Sitzung mit Geheimnissen.

### Projekte, Provider, Sicherheit und mehr
- Projektregister mit Gruppen, Sitzungen in Git-Worktrees.
- Katalogbasierte Provider-Einstellungen (models.dev), GitHub-Copilot-Login,
  Retry mit Backoff, Kosten pro Sitzung.
- Zugriffstoken, Pfadschutz, Schwärzung von Geheimnissen, Berechtigungsregeln.
- Lokaler Code-Index (tantivy), AST-Suche, Abhängigkeitsgraph, Code-Map.
- MCP-Server-Modus: `bebok-server mcp --project <dir>`.
- Statistiken, Debug-Ansicht, Skills, Plugins, Browser-Erweiterung,
  automatische Updates, Oberfläche in 12 Sprachen.

## Vergleich mit anderen Tools

Bebok vereint Ideen aus Claude Code, Cursor, Aider, LiteLLM, Playwright MCP und anderen Tools, nativ in Rust ohne LLM-Framework umgesetzt. Vollständige Vergleichstabelle und was Bebok nicht hat: [englisches README](../../README.md#how-bebok-compares).

## Screenshots

![Chat: Tool-Aufrufe als einzeilige Zeilen und Gruppen, Sitzungs-Panel mit Tokens, Kosten und Sub-Agenten](../screenshots/chat-tool-groups.png)

![Agents-Panel: Live-Sub-Agenten eines Orchestrator-Laufs mit Modell, Dauer und Token-Verbrauch](../screenshots/agents-panel.png)

![Explorer: Changes-Ansicht des Git-Arbeitsbaums, Editor mit Git-Gutter](../screenshots/explorer-changes.png)

![Git-Panel: Arbeitsbaum, Commit, Reset und Branches neben dem Chat](../screenshots/git-panel.png)

![Changes-Panel mit Diff einer vom Agenten geänderten Datei](../screenshots/changes-diff.png)

![Einstellungen > Providers: eingebaute Provider, CLI-Agenten, maskierter API-Schlüssel](../screenshots/settings-providers.png)

![Einstellungen > General: Sitzungsfreigabe über einen ngrok-Tunnel und Gast-Zusammenarbeit](../screenshots/settings-sharing.png)

![Share-Dialog im Chat: Gültigkeit der Einladung, Gastfreigabe, Einladungen und Gäste](../screenshots/share-dialog.png)

![Kontextmenü eines Ordners im Explorer](../screenshots/context-menu-explorer.png)

## Downloads

Release-Seite: <https://github.com/henrykbrzoska/bebok/releases/latest>
(Prüfsummen in `SHA256SUMS.txt`). Installer für Windows x64, Linux x64 (deb,
AppImage, portabel) und macOS (Apple Silicon, Intel) sowie ein eigenständiger
`bebok-server`. Die Builds sind **nicht signiert**: unter macOS Rechtsklick >
Öffnen, unter Windows „Weitere Informationen“ > „Trotzdem ausführen“. Android: Die `.apk` des Remote-Clients (Vorschau) hängt am selben Release.

## Schnellstart (aus dem Quellcode)

Voraussetzungen: Rust >= 1.88, Node.js 22 (>= 20) + npm, für die Desktop-App
die Tauri-2-Systemabhängigkeiten ([tauri.app](https://tauri.app/start/prerequisites/)).

```bash
npm run doctor                    # prüft Werkzeuge und Abhängigkeiten
npm run full-build-dev -- --open  # Engine (debug) + ng serve, Browser bereits verbunden
npm run full-build-app            # Engine release + Sidecar + Tauri-Pakete für dieses OS
```

## Lizenz

AGPL-3.0-or-later - siehe [LICENSE](../../LICENSE).
