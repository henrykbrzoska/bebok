# Handoff: przebudowa README — funkcje na pierwszym planie

Notatka do kolejnej sesji. Cel: zaktualizować `README.md` (i 11 tłumaczeń w
`docs/readme/`) tak, żeby **funkcje były pierwszą rzeczą po tytule**, a nie
pojawiały się dopiero po screenshotach. Ten plik usuń po zrobieniu zadania (nie
commitować go do `main`).

## 1. Stan obecny README (2026-12-18)

- Nagłówek `# Bebok 1.17.2` i `## Downloads (1.17.2)` są nieaktualne; ostatni
  release to **1.19.2** (`b65e49e`). Wersji nie poprawiać ręcznie, jeśli
  `npm run release` je bumpuje; sprawdzić, czy README jest w zakresie skryptu
  (`scripts/release.mjs`).
- Kolejność sekcji: intro + bullet list „What you get” → `## Screenshots`
  (9 obrazów, l. 42) → `## Features` (l. 62: Chat, Explorer, Panels, Agents &
  verification, CLI agents, Session sharing, Projects & git, Providers &
  models, Security, Also) → Supported providers → Downloads → Quick start →
  Configuration → Development → Releasing → Contributing → License.
- Tłumaczenia: `docs/readme/README.{pl,de,es,fr,it,pt,uk,hi,ja,ko,zh}.md` —
  muszą dostać tę samą strukturę (tłumaczenie maszynowe OK).

## 2. Docelowa struktura

1. Tytuł + linki językowe + **jedno zdanie** czym jest Bebok.
2. `## Features at a glance` — tabela/siatka głównych możliwości (sekcja 3
   niżej), każda pozycja: nazwa, 1 zdanie „co robi”, link do szczegółów.
3. `## Features` — szczegóły pogrupowane tematycznie (co to / jak działa /
   jak to się nazywa gdzie indziej).
4. `## How Bebok compares` — krótka tabela odpowiedników (Claude Code, Cursor,
   Aider, LangChain/LangGraph, Strands, Semantic Kernel, AgentGateway, LiteLLM,
   Playwright MCP). Bez deprecjonowania innych narzędzi — rzeczowo.
5. `## Screenshots` (przenieść niżej lub rozproszyć przy funkcjach).
6. Reszta bez zmian: providers, downloads, quick start, config, dev, release…

Zasada: nie obiecywać rzeczy, których nie ma (sekcja 5). Pozycje oznaczone
„niezweryfikowane” sprawdzić w kodzie przed wpisaniem.

## 3. Katalog funkcji (materiał do README)

Legenda: **[V]** zweryfikowane w kodzie w poprzedniej sesji, **[A]** na podstawie
`AGENTS.md`/README (sprawdzić szczegóły przed publikacją).

### Agent i autonomia

| Funkcja | Co to / jak działa | Gdzie w kodzie | Odpowiedniki |
|---|---|---|---|
| Pętla agenta [A] | Model sam wybiera narzędzia; streaming odpowiedzi, wykonanie narzędzi, przycinanie wyjścia i kontekstu do `context_budget`. Własna implementacja w Ruście, bez LangChaina. | `bebok-core/src/agent/{turn,exec,request}.rs` | Strands Agents (model-driven loop), LangChain AgentExecutor, Semantic Kernel ChatCompletionAgent |
| Presety agentów [A] | `code` / `ask` / `plan` / `debug` / `orchestrator` + agenci z plików przeładowywani na gorąco. | `agent/preset.rs` | Claude Code subagents / plan mode, Cursor modes |
| Multi-agent / orchestrator [A] | Orchestrator deleguje do subagentów z rosteru `fleet`; limit współbieżności (`SlotGate`), nadzór `task_status/wait/cancel`, watchdog restartuje zapętlonych i oddaje zadanie po `max_restarts`. | `agent/`, `watchdog.rs`, `docs/orchestrator.md` | LangGraph supervisor, Strands Agents-as-Tools, CrewAI, AutoGen |
| Pełna autonomia [A] | Tryb `yolo` — narzędzia bez pytania. | `permission/`, config `yolo` | Claude Code `--dangerously-skip-permissions`, Cursor YOLO, Codex `--full-auto` |
| Półautonomia [A] | Odczyt dozwolony, mutacje pytają; klasy safe/caution/dangerous; `verify.buildTest` = auto/ask/off (off twardo blokuje testy); presety `ask`/`plan` tylko do odczytu; `ask_user` (≤4 pytania × 2–4 opcje); plugin `bebok-jev` automatycznie rozstrzyga pytania o uprawnienia, przy błędzie popup użytkownika. | `tool_safety.rs`, `build_test_gate.rs`, `jev_tool.rs` | Claude Code allow/ask/deny + auto mode, Cline/Roo auto-approve, Codex approval modes |
| Prompt scheduler [V] | Prompty odpalane cyklicznie: interwał (`interval_mins`) lub godzina/dzień tygodnia; per projekt i agent; tick co 30 s; event `schedule.ran`; UI `/schedules`. | `bebok-core/src/scheduler.rs` | Claude Code `/schedule` + `/loop`, ChatGPT Tasks, Cursor Background Agents, cron w n8n |
| Batch API [A] | Tańsze zadania asynchroniczne przez OpenRouter Batch (`:batch`), bez blokady tury. | `batch.rs`, `services/batch.rs` | OpenAI / Anthropic Batch API |
| Weryfikacja frontendu [A] | Agent sam otwiera stronę w przeglądarce, robi screenshot, sprawdza konsolę → `Status: PASS\|FAIL`. | `verify_prompt.rs` | Playwright MCP + Claude Code |

### Modele

| Funkcja | Co to / jak działa | Gdzie | Odpowiedniki |
|---|---|---|---|
| Warstwa modeli [V] | Jeden trait `Provider` (`stream → StreamEvent`: Text/Thinking/ToolCall/ExternalTool/Done), protokoły OpenAI Chat, OpenAI Responses, Anthropic Messages; 12 wbudowanych providerów. | `bebok-llm/src/provider.rs`, `protocols/` | LangChain ChatModel, LiteLLM, Semantic Kernel AI connectors |
| Model registry [A] | Dołączony snapshot models.dev (kontekst, ceny, możliwości), nadpisywalny `BEBOK_MODEL_CATALOG`; liczenie kosztu tury. | `model_catalog.rs`, `cost` | models.dev (OpenCode), LiteLLM model prices JSON, OpenRouter `/models`. (≠ MLflow/W&B Model Registry — tam wersjonuje się własne modele) |
| Retry i klasyfikacja błędów [A] | `rate_limited` / `server_error` / `auth_error`…; 3 próby, backoff, `retry-after`. | `bebok-llm` | LangChain `with_retry`, LiteLLM retries |
| Agenci CLI jako modele [A] | Claude Code, Codex, Copilot CLI, Grok, WorkBuddy uruchamiane jako `Provider`; uprawnienia przez hooki fail-closed z tokenem per tura; opcjonalnie trwały proces per sesja. | `bebok-cli-agents`, `docs/cli-agents.md` | Conductor, Claude Squad, Vibe Kanban |
| GitHub Copilot device flow [A] | Logowanie jak w VS Code. | `providers/copilot.rs` | VS Code Copilot |

### Narzędzia, MCP, wiedza o kodzie

| Funkcja | Co to / jak działa | Gdzie | Odpowiedniki |
|---|---|---|---|
| Wbudowane narzędzia [A] | Pliki + natywne coreutils (grep, find, tree, diff, wc, sha256sum…) działające identycznie na Windows/macOS/Linux; `pathguard` zamyka ścieżki w projekcie. | `bebok-tools` | Claude Code tools, Strands `@tool`, SK plugins |
| Klient MCP [A] | stdio + streamable HTTP; narzędzia jako `mcp__<server>__<tool>`. | `bebok-mcp` | Strands MCP, Claude Desktop, AgentGateway (agregacja MCP) |
| Bebok jako serwer MCP [A] | `bebok-server mcp [--project] [--read-only] [--exclude a,b]` wystawia narzędzia Beboka innym klientom (np. Claude Code). | `mcp_server.rs` | Serena, Desktop Commander |
| Indeks kodu [V] | Pełnotekstowy tantivy (BM25), domyślnie włączony; `code_index_search`, ranking Find in Files. Bez embeddingów. | `bebok-index` | Cursor codebase indexing (u nich wektorowo), Sourcegraph |
| `code_ast` [A] | Zapytania strukturalne tree-sitter (Rust/TS/JS/PHP/Python). Opt-in. | `bebok-core` | ast-grep, ctags |
| Repo map / graf zależności [A] | `code_map` (opis katalogów) + `code_graph_depends/dependents/impact`. Opt-in. | `code_map`, `code_graph` | Aider repo map |
| Czytnik dokumentów [V] | PDF, DOCX, XLSX, PPTX, ODT, RTF, EPUB w zwykłym `read_file` (parametr `pages`); detekcja po zawartości; cache; limity 20 MB wejścia, 200 tys. znaków wyjścia, ochrona przed zip-bombą (128 MB / 10 tys. wpisów); bez OCR. | `bebok-tools/src/doc_extract/` | LangChain Document Loaders, Unstructured, Docling, MarkItDown, LlamaParse |
| Skille i AGENTS.md [A] | Wykrywanie, przełączanie, składanie promptu. | `bebok-skills` | Claude Code Skills / CLAUDE.md, Cursor Rules |
| Pluginy [A] | In-process + binarki JSON-lines po stdio z rejestru (sha256, ochrona zip/tar-slip). | `plugin/` | rozszerzenia VS Code, SK filters (hooki) |
| Debugger PHP [A] | Xdebug dla agenta (preset `debug`) + debugger w Explorerze. | `agent/xdebug_tools.rs` | VS Code DAP |

### Przeglądarka

| Funkcja | Co to / jak działa | Gdzie | Odpowiedniki |
|---|---|---|---|
| Chromium przez CDP [A] | Jedna przeglądarka na sesję, podgląd na żywo (`browser.frame`), nigdy nie pobierana (systemowy Chrome). | `bebok-tools/src/browser/` | Playwright MCP, browser-use |
| Captcha handoff [A] | `browser_solve_captcha` otwiera widoczne okno, człowiek rozwiązuje, agent kontynuuje z ciasteczkami. | `browser/handoff.rs` | Operator takeover, browser-use |
| Remote browser [A] | Rozszerzenie Bebok Companion (Chrome MV3 + Firefox) steruje Twoją przeglądarką z zalogowanymi kontami. | `client/chrome-extension/` | Claude in Chrome |
| CloakBrowser (eksperymentalne) [V] | `browser.engine = "cloak"`, opt-in. **Na razie niezacommitowane** — wpisać do README dopiero po merge. | `docs/cloak-browser.md` | Camoufox, Browserbase |

### Bezpieczeństwo

| Funkcja | Co to / jak działa | Gdzie | Odpowiedniki |
|---|---|---|---|
| Reguły uprawnień [A] | globset na `tool(arg-text)` → allow/ask/deny; kolejność YOLO → agent → projekt → global → domyślne. | `permission/` | Claude Code permissions, AgentGateway RBAC, SK function filters |
| Token i CORS [A] | 64-hex token per uruchomienie (Bearer / `?token=`), CORS tylko localhost/tauri/capacitor; `/config` i `/debug/log` maskują sekrety. | `auth.rs`, `cors.rs` | — |
| Path guard [A] | Ścieżki zamknięte w katalogu projektu. | `pathguard.rs` | Claude Code working dirs |
| Change tracking [A] | Snapshot przy pierwszym zapisie, diff i revert per sesja. | `change_tracking.rs` | Cursor checkpoints, Claude Code rewind |
| Terminal [A] | Jednorazowe tickety WebSocket (30 s), env czyszczony z `*TOKEN*/*SECRET*/*API_KEY*/*PASSWORD*`. | `bebok-pty` | — |
| Hooki CLI fail-closed [A] | Bez tokena tury → odmowa; token nigdy na dysku. | `routes/cli_hook.rs` | Claude Code hooks |

Uczciwie dopisać: **brak sandboxu systemowego** (kontener/Landlock/Seatbelt) —
ochrona na poziomie reguł i ścieżek.

### SSH [V]

- Trwały proces `ssh -T` per połączenie → `cd`, zmienne i funkcje zostają.
- Każda komenda opakowana markerem `__BEBOK_EOF_<nonce>__ <exit> <PWD>` (koniec
  wyjścia, kod wyjścia, bieżący katalog).
- Auth: najpierw `BatchMode=yes` (klucz/agent); potem okno hasła w GUI
  (`ssh.prompt`) → `SSH_ASKPASS`. Hasło nie trafia do modelu, transkryptu ani
  logów; tymczasowe pliki usuwane od razu.
- Limity: 8 sesji, 200 KB wyjścia, timeout 120 s (max 600 s), 5 min na hasło.
- Systemowy OpenSSH → działa `~/.ssh/config` i known_hosts. Domyślnie włączone,
  wyłączalne per projekt.
- Odpowiedniki: VS Code Remote-SSH, JetBrains Gateway, Warp.
- Kod: `bebok-tools/src/ssh/{mod,tools}.rs`.

### Observability i eksperymenty (częściowo)

- `llm_trace.rs` — bufor ostatnich wywołań LLM w pamięci, widok `/debug`.
- `/debug/log` (tylko `BEBOK_DIAGNOSTIC=1`), SSE `GET /event`, `GET /stats`
  (tokeny, koszty), logi stderr (`RUST_LOG`).
- Historia sesji w SQLite z FTS, fork sesji = ten sam kontekst na innym modelu.
- Odpowiedniki (pełniejsze): LangSmith, Langfuse, Arize Phoenix, Helicone;
  MLflow / W&B / promptfoo dla eksperymentów.

### IDE i współpraca [A]

Explorer z edytorem, git gutter, blame, Find in Files, podgląd PDF/Office,
panel Git, worktrees (`.bebok/worktrees/<branch>`), terminale PTY ze
scrollbackiem, command palette, widok diffów; share sesji przez link/QR z
gośćmi, czatem i blokadami plików (domyślnie wyłączone). Szczegóły są już w
obecnym README (sekcje Explorer, Panels, Session sharing) — skrócić, nie
przepisywać od zera.

## 4. Pozycjonowanie (do intro / „How Bebok compares”)

Bebok w jednym silniku łączy: Claude Code (uprawnienia, hooki, skille,
subagenci), Cursora (checkpointy, indeks), Aidera (repo map), LiteLLM (wielu
dostawców + katalog modeli), Playwright MCP (przeglądarka), lekkie IDE
(terminal, explorer, SSH) oraz pętlę agenta w stylu Strands — bez LangChaina,
wszystko natywnie w Ruście. Dodatkowo działa jako serwer MCP i jako nadzorca
innych agentów CLI.

## 5. Czego NIE wpisywać jako funkcji (nie istnieje)

- Vector search / embeddings / vector store / chunking (grep w `bebok-index`
  pusty).
- Generator serwerów MCP z promptu — jest tylko `POST /mcp` (konfiguracja
  istniejącego serwera) i skille `skill-creator`, `tool-authoring`.
- Structured output (`response_format` / `json_schema`) — dane tylko przez
  tool calls.
- LCEL / ogólny graf stanów (LangGraph), Swarm/Graph ze Strands, Process
  Framework z SK.
- OpenTelemetry / trwałe trace'y / ewaluacje i datasety.
- Cache odpowiedzi LLM (jest tylko prompt caching dostawcy, `cache_policy.rs`).
- Fallback na inny model po porażce (jest tylko retry tego samego).
- A2A, OAuth, rate limiting (vs AgentGateway).
- Sandbox systemowy.

Można je ewentualnie dodać jako „Roadmap / not yet” — decyzja użytkownika.

## 6. Checklista na sesję

- [ ] Zweryfikować pozycje **[A]** w kodzie (szybko: `code_index_search`).
- [ ] Przebudować `README.md` wg sekcji 2; screenshoty zostawić, przenieść.
- [ ] Wersja w nagłówku/Downloads — sprawdzić, czy robi to `npm run release`.
- [ ] Zsynchronizować 11 tłumaczeń w `docs/readme/`.
- [ ] Wpis w `CHANGELOG.md` pod `## Unreleased` → `### Other` (np. „README now
      leads with a feature overview and comparison with other tools”).
- [ ] Commit `docs: lead README with feature overview` (bez trailerów
      atrybucji), osobna gałąź/worktree, PR do `main`.
- [ ] Usunąć ten plik.
