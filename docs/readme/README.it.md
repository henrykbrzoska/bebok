# Bebok

[English](../../README.md) · [Polski](README.pl.md) · [Deutsch](README.de.md) ·
[Español](README.es.md) · [Français](README.fr.md) ·
**Italiano** · [Português](README.pt.md) ·
[Українська](README.uk.md) · [हिन्दी](README.hi.md) ·
[日本語](README.ja.md) · [한국어](README.ko.md) ·
[中文](README.zh.md)

> Questa traduzione copre descrizione, funzionalità e avvio rapido.
> Configurazione, elenco dei provider, variabili d'ambiente e note per gli
> sviluppatori sono nel [README in inglese](../../README.md).

Bebok è un agente di programmazione IA locale con IDE integrato: un motore in Rust esegue l'agente, i suoi strumenti, i permessi e i sub-agenti sulla tua macchina e comunica solo con i provider LLM che configuri.

## Funzionalità in breve

| Funzionalità | Cosa fa |
|---|---|
| Agente e preset | Il modello sceglie gli strumenti; preset `code` / `ask` / `plan` / `debug` / `orchestrator` e agenti personalizzati. |
| Multi-agente | Un orchestratore delega a una flotta di sub-agenti con limite di concorrenza e watchdog. |
| Autonomia regolabile | Dalla sola lettura, alle regole allow / ask / deny, fino al pieno YOLO. |
| Domande in un dialogo | Se una richiesta è ambigua, l'agente pone fino a 4 domande a scelta multipla in un popup invece di indovinare (anche con gli agenti CLI); le risposte restano nella trascrizione. |
| Qualsiasi modello | 12 provider integrati, catalogo models.dev, tracciamento dei costi. |
| Agenti CLI | Claude Code, Codex, Copilot CLI, Grok e WorkBuddy come provider, controllati dagli hook di Bebok. |
| Browser | Chromium via CDP, captcha passato a te, controllo del tuo browser tramite l'estensione. |
| Conoscenza del codice | Indice full-text del codice, query AST, grafo delle dipendenze. |
| Documenti | PDF, Office, ODT, RTF ed EPUB letti come testo. |
| MCP e SSH | Usa server MCP e fa da server MCP; shell SSH persistenti. |
| IDE | Explorer, pannello Git, terminali, Xdebug, tracciamento modifiche con ripristino. |
| Condivisione | Link o QR, gli ospiti seguono dal vivo, lock dei file. |
| Pianificazioni e batch | Prompt ricorrenti; job più economici con l'OpenRouter Batch API. |

## Funzionalità

### Chat
- Ogni chiamata a uno strumento occupa una riga; i turni consecutivi di soli
  strumenti si uniscono in un gruppo con il consumo In/Out sommato.
- Indicatori del livello di sicurezza (`safe` / `caution` / `dangerous` /
  `uncategorized`) con legenda.
- Indicatore del contesto, pulsante «Compact context» e compattazione automatica all'85 %.
- Link intelligenti ai file e riferimenti di riga (`a.rs:23`, `Foo.cs(23,5)`,
  `a.py#L23`, ...) aperti in Preview o nell'editor.
- Pulsanti di copia su blocchi di codice, comandi, percorsi e messaggi.
- `ask_user`: l'agente pone domande a scelta multipla invece di indovinare.
- Allegati: immagini per i modelli con visione, file di testo e documenti (PDF,
  Word, Excel, PowerPoint, ODT, EPUB, RTF).
- Livello di «thinking» per sessione e un tour guidato al primo avvio.

### Explorer (IDE integrato)
- Albero che rispetta `.gitignore`, viste Project / Changes.
- Editor con Ctrl+S, vai alla definizione e Go to File.
- Completamento fuzzy (`gtUsr` trova `getUser`) con firme.
- Find in Files ordinato dall'indice del codice, limitabile alle cartelle scelte.
- Git gutter, cronologia dei file e colonna blame.
- File PDF e Office mostrati come testo.
- **Xdebug** (PHP): breakpoint, esecuzione passo passo, stack delle chiamate,
  variabili, watch, mappature dei percorsi per ddev / Docker e tunnel SSH.
  Vedi [docs/xdebug.md](../xdebug.md).

### Pannelli (cassetto destro, selezione multipla)
- **Session** - token, cache, costo, sotto-agenti, modelli, server MCP, skill.
- **Git** - staged / unstaged / untracked, branch con ahead/behind, log con diff,
  commit (amend), reset, stash, checkout, cherry-pick, fetch / pull / push, grafo dei branch.
- **Explorer**, **Terminal** (PTY del motore + processi in background),
  **Agents** (trascrizione in diretta dei sotto-agenti), **Changes** (diff e
  ripristino), **Preview** (Markdown), **Browser**, **Batch**, **Debug**.

### Agenti e verifica
- Preset e agenti personalizzati in file `*.md` (ricaricamento a caldo).
- Delega tramite `fleet` alla flotta configurata, con limite di concorrenza,
  supervisione (`task_status` / `task_wait` / `task_cancel` / `task_report`) e
  un watchdog che riavvia i sotto-agenti bloccati.
- Verifica autonoma del frontend con gate `Status: PASS` / `FAIL`; policy di
  build e test (`auto` / `ask` / `off`).
- Strumenti browser (Chrome/Edge/Chromium via CDP), `browser_solve_captcha`,
  `bash` in background con attesa di prontezza, sessioni `ssh` persistenti,
  prompt pianificati, job batch OpenRouter.

### Agenti CLI
- Claude Code, OpenAI Codex CLI, Grok Build e GitHub Copilot CLI come provider
  (`claude-cli/sonnet`, `codex-cli/<model>`, `copilot-cli/auto`).
- Rilevamento e test in Impostazioni > Providers; i profili gestiti applicano i
  permessi di Bebok tramite hook ed espongono i suoi strumenti come server MCP.
- Sola lettura per impostazione predefinita; `bypassPermissions` non viene mai usato.
  Dettagli: [docs/cli-agents.md](../cli-agents.md).

### Condivisione della sessione e collaborazione
- Link di invito con codice QR (scadenza, approvazione ospiti, revoca) tramite un tunnel ngrok.
- Gli ospiti seguono nel browser o in Bebok (`bebok://join/...`).
- «Let guests collaborate»: presenza, blocchi sui file, chat host/ospite e
  negoziazione quando due agenti vogliono lo stesso file.
- Il link è pubblico: non condividere sessioni che contengono segreti.

### Progetti, provider, sicurezza e altro
- Registro dei progetti con gruppi, sessioni in worktree git.
- Impostazioni dei provider basate sul catalogo models.dev, accesso GitHub
  Copilot, tentativi ripetuti con backoff, costo per sessione.
- Token di accesso, protezione dei percorsi, oscuramento dei segreti, regole dei permessi.
- Indice del codice locale (tantivy), ricerca AST, grafo delle dipendenze, mappa del codice.
- Modalità server MCP: `bebok-server mcp --project <dir>`.
- Statistiche, vista Debug, skill, plugin, estensione del browser,
  aggiornamenti automatici, interfaccia in 12 lingue.

## Confronto con altri strumenti

Bebok unisce idee di Claude Code, Cursor, Aider, LiteLLM, Playwright MCP e altri strumenti, implementate nativamente in Rust senza framework LLM. Tabella completa delle corrispondenze e cosa Bebok non ha: [README in inglese](../../README.md#how-bebok-compares).

## Screenshot

![Chat: chiamate agli strumenti compresse in righe e gruppi, pannello sessione con token, costo e sotto-agenti](../screenshots/chat-tool-groups.png)

![Pannello Agents: sotto-agenti in diretta di un'esecuzione dell'orchestratore con modello, durata e token](../screenshots/agents-panel.png)

![Explorer: vista Changes dell'albero di lavoro git, editor con marcatori del git gutter](../screenshots/explorer-changes.png)

![Pannello Git: albero di lavoro, commit, reset e branch accanto alla chat](../screenshots/git-panel.png)

![Pannello Changes con il diff di un file modificato dall'agente](../screenshots/changes-diff.png)

![Impostazioni > Providers: provider integrati, agenti CLI, chiave API mascherata](../screenshots/settings-providers.png)

![Impostazioni > General: condivisione della sessione tramite tunnel ngrok e collaborazione con gli ospiti](../screenshots/settings-sharing.png)

![Finestra Share nella chat: durata dell'invito, approvazione degli ospiti, inviti e ospiti](../screenshots/share-dialog.png)

![Menu contestuale di una cartella nell'Explorer](../screenshots/context-menu-explorer.png)

## Download

Pagina della release: <https://github.com/henrykbrzoska/bebok/releases/latest>
(checksum in `SHA256SUMS.txt`). Installer per Windows x64, Linux x64 (deb,
AppImage, portabile) e macOS (Apple silicon, Intel), più un `bebok-server`
autonomo. Le build **non sono firmate**: su macOS clic destro > Apri; su Windows
«Ulteriori informazioni» > «Esegui comunque». Android: l'`.apk` del client remoto (anteprima) è allegato alla stessa release.

## Avvio rapido (dal sorgente)

Requisiti: Rust >= 1.88, Node.js 22 (>= 20) + npm e, per l'app desktop, le
dipendenze di sistema di Tauri 2 ([tauri.app](https://tauri.app/start/prerequisites/)).

```bash
npm run doctor                    # controlla strumenti e dipendenze
npm run full-build-dev -- --open  # motore (debug) + ng serve, browser già collegato
npm run full-build-app            # motore release + sidecar + pacchetti Tauri per questo OS
```

## Licenza

AGPL-3.0-or-later - vedi [LICENSE](../../LICENSE).
