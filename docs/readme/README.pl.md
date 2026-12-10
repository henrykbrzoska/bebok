# Bebok 1.17.2

[English](../../README.md) · **Polski** · [Deutsch](README.de.md) ·
[Español](README.es.md) · [Français](README.fr.md) ·
[Italiano](README.it.md) · [Português](README.pt.md) ·
[Українська](README.uk.md) · [हिन्दी](README.hi.md) ·
[日本語](README.ja.md) · [한국어](README.ko.md) ·
[中文](README.zh.md)

> Tłumaczenie obejmuje opis, funkcje i szybki start. Konfiguracja, lista
> providerów, zmienne środowiskowe i informacje dla deweloperów są w
> [angielskim README](../../README.md).

Bebok to lokalny agent AI do programowania z wbudowanym IDE. Bezgłowy silnik
w Ruście (axum + tokio, HTTP + SSE + WebSocket) zarządza sesjami, narzędziami,
uprawnieniami, sub-agentami i konfiguracją; cienki klient Angular tylko go
wyświetla. Klient działa jako aplikacja desktopowa (Tauri 2, silnik dołączony
jako sidecar) albo w przeglądarce, połączony z samodzielnie uruchomionym
silnikiem. Wszystko działa na Twoim komputerze; ruch sieciowy idzie tylko do
skonfigurowanych providerów LLM (i, gdy go włączysz, do tunelu udostępnionej
sesji).

W jednym oknie dostajesz:

- **Agenta, który wykonuje pracę** - presety `code` / `ask` / `plan` / `debug` /
  `orchestrator`, flotę równoległych sub-agentów z watchdogiem, autonomiczną
  weryfikację frontendu w prawdziwej przeglądarce, serwery deweloperskie w tle,
  SSH, MCP, skille i pluginy.
- **Dowolny model** - 13 wbudowanych providerów HTTP (OpenAI, Anthropic, Z.ai,
  xAI, DeepSeek, Google, Mistral, Groq, Qwen, OpenRouter, OpenCode Zen, Ollama,
  GitHub Copilot) oraz agentowe CLI jako providerzy: Claude Code, OpenAI Codex
  CLI, Grok Build i GitHub Copilot CLI, wszystkie sterowane narzędziami Beboka.
- **IDE dookoła** - Explorer z edytorem, rozmytym autouzupełnianiem, git gutterem,
  blame, Find in Files, podglądem PDF/Office i debuggerem Xdebug; pełny panel Git;
  terminale należące do silnika; śledzenie zmian z diffem i cofaniem.
- **Kontrola po Twojej stronie** - reguły uprawnień, poziomy bezpieczeństwa
  narzędzi, token dostępu generowany przy każdym starcie, ochrona ścieżek,
  agenci CLI domyślnie tylko do odczytu.
- **Wspólna praca** - udostępnij sesję linkiem lub kodem QR; goście śledzą ją na
  żywo, wysyłają prompty, piszą z Tobą na czacie i dostają blokady plików z
  negocjacją konfliktów.

Plany: aplikacja na Androida (czat + zdalne śledzenie) w przygotowaniu - nic nie
jest jeszcze wydane.

## Zrzuty ekranu

![Czat: wywołania narzędzi zwinięte w jednoliniowe wiersze i grupy, panel sesji z tokenami, kosztem i sub-agentami](../screenshots/chat-tool-groups.png)

![Panel Agents: sub-agenci orkiestratora na żywo z modelem, czasem i zużyciem tokenów](../screenshots/agents-panel.png)

![Explorer: widok Changes drzewa roboczego git, edytor ze znacznikami git guttera](../screenshots/explorer-changes.png)

![Panel Git: drzewo robocze, commit, reset i gałęzie obok czatu](../screenshots/git-panel.png)

![Panel Changes z diffem pliku zmienionego przez agenta](../screenshots/changes-diff.png)

![Ustawienia > Providers: wbudowani providerzy, agenci CLI, zamaskowany klucz API](../screenshots/settings-providers.png)

![Ustawienia > General: udostępnianie sesji przez tunel ngrok i współpraca z gośćmi](../screenshots/settings-sharing.png)

![Okno Share w czacie: czas ważności zaproszenia, akceptacja gości, zaproszenia i goście](../screenshots/share-dialog.png)

![Menu kontekstowe folderu w Explorerze](../screenshots/context-menu-explorer.png)

## Funkcje

### Czat
- Każde wywołanie narzędzia to jeden wiersz; kolejne tury złożone tylko z narzędzi
  łączą się w grupę z sumą zużycia In/Out.
- Kropki poziomu bezpieczeństwa narzędzi (`safe` / `caution` / `dangerous` /
  `uncategorized`) z legendą.
- Licznik kontekstu, przycisk „Compact context” i automatyczna kompakcja przy 85 %.
- Inteligentne linki do plików i odwołania do linii (`a.rs:23`, `Foo.cs(23,5)`,
  `a.py#L23`, ...) otwierane w podglądzie lub edytorze.
- Przyciski kopiowania przy blokach kodu, poleceniach, ścieżkach i wiadomościach.
- `ask_user`: agent zadaje pytania wielokrotnego wyboru zamiast zgadywać.
- Załączniki: obrazy dla modeli z wizją, pliki tekstowe i dokumenty (PDF, Word,
  Excel, PowerPoint, ODT, EPUB, RTF).
- Poziom „thinking” na sesję oraz przewodnik przy pierwszym uruchomieniu.

### Explorer (wbudowane IDE)
- Drzewo respektujące `.gitignore`, widoki Project / Changes.
- Edytor z zapisem Ctrl+S, przejściem do definicji i Go to File.
- Rozmyte autouzupełnianie (`gtUsr` znajduje `getUser`) z podpisami funkcji.
- Find in Files rankingowane indeksem kodu, z ograniczeniem do wybranych folderów.
- Git gutter, historia pliku i kolumna blame.
- Podgląd PDF i dokumentów Office jako tekst.
- **Xdebug** (PHP): breakpointy, krokowanie, stos wywołań, zmienne, watche,
  mapowania ścieżek dla ddev / Dockera i tunel SSH. Zobacz [docs/xdebug.md](../xdebug.md).

### Panele (prawa szuflada, wielokrotny wybór)
- **Session** - tokeny, cache, koszt, sub-agenci, modele, serwery MCP, skille.
- **Git** - staged / unstaged / untracked, gałęzie z ahead/behind, log z diffem,
  commit (amend), reset, stash, checkout, cherry-pick, fetch / pull / push, graf gałęzi.
- **Explorer**, **Terminal** (PTY silnika + procesy w tle), **Agents** (transkrypt
  sub-agentów na żywo), **Changes** (diff i cofanie), **Preview** (Markdown),
  **Browser**, **Batch**, **Debug**.

### Agenci i weryfikacja
- Presety oraz własni agenci w plikach `*.md` (przeładowanie na gorąco).
- Delegowanie przez `fleet` do floty z ustawień, z limitem współbieżności,
  nadzorem (`task_status` / `task_wait` / `task_cancel` / `task_report`) i
  watchdogiem restartującym zapętlonych sub-agentów.
- Autonomiczna weryfikacja frontendu z bramką `Status: PASS` / `FAIL`; polityka
  buildów i testów (`auto` / `ask` / `off`).
- Narzędzia przeglądarki (Chrome/Edge/Chromium przez CDP), `browser_solve_captcha`,
  `bash` w tle z oczekiwaniem na gotowość, trwałe sesje `ssh`, harmonogramy promptów,
  zadania batch OpenRouter.

### Agenci CLI
- Claude Code, OpenAI Codex CLI, Grok Build i GitHub Copilot CLI jako providerzy
  (`claude-cli/sonnet`, `codex-cli/<model>`, `copilot-cli/auto`).
- Wykrywanie i test w Ustawieniach > Providers; profile zarządzane wymuszają
  uprawnienia Beboka przez hooki i udostępniają narzędzia Beboka jako serwer MCP.
- Domyślnie tylko odczyt; `bypassPermissions` nigdy nie jest używane.
  Szczegóły: [docs/cli-agents.md](../cli-agents.md).

### Udostępnianie sesji i współpraca
- Link z kodem QR (czas ważności, akceptacja gości, odwołanie) przez tunel ngrok.
- Goście śledzą transkrypt w przeglądarce lub w Beboku (`bebok://join/...`).
- „Let guests collaborate”: obecność, blokady plików, czat host/gość i
  negocjacja, gdy dwa agenty chcą ten sam plik.
- Link jest publiczny - nie udostępniaj sesji zawierających sekrety.

### Projekty, providerzy, bezpieczeństwo i reszta
- Rejestr projektów z grupami, sesje w worktree git.
- Ustawienia providerów oparte na katalogu models.dev, logowanie do GitHub Copilot,
  ponawianie z backoffem, koszt na sesję.
- Token dostępu, ochrona ścieżek, redakcja sekretów, reguły uprawnień.
- Lokalny indeks kodu (tantivy), wyszukiwanie AST, graf zależności, mapa kodu.
- Tryb serwera MCP: `bebok-server mcp --project <dir>`.
- Statystyki, widok Debug, skille, pluginy, rozszerzenie przeglądarki,
  automatyczne aktualizacje, UI w 12 językach.

## Pobieranie (1.17.2)

Strona wydania: <https://github.com/henrykbrzoska/bebok/releases/tag/1.17.2>
(sumy kontrolne w `SHA256SUMS.txt`). Instalatory dla Windows x64, Linux x64
(deb, AppImage, portable) i macOS (Apple silicon, Intel) oraz samodzielny
`bebok-server`. Buildy **nie są podpisane**: na macOS prawy klik > Otwórz, na
Windows „Więcej informacji” > „Uruchom mimo to”.

## Szybki start (ze źródeł)

Wymagania: Rust >= 1.88, Node.js 22 (>= 20) + npm, a dla aplikacji desktopowej
zależności systemowe Tauri 2 ([tauri.app](https://tauri.app/start/prerequisites/)).

```bash
npm run doctor                    # sprawdza narzędzia i zależności
npm run full-build-dev -- --open  # silnik (debug) + ng serve, przeglądarka już połączona
npm run full-build-app            # silnik release + sidecar + paczki Tauri dla tego systemu
```

## Licencja

AGPL-3.0-or-later - zobacz [LICENSE](../../LICENSE).
