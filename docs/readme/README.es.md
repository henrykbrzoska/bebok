# Bebok

[English](../../README.md) · [Polski](README.pl.md) · [Deutsch](README.de.md) ·
**Español** · [Français](README.fr.md) ·
[Italiano](README.it.md) · [Português](README.pt.md) ·
[Українська](README.uk.md) · [हिन्दी](README.hi.md) ·
[日本語](README.ja.md) · [한국어](README.ko.md) ·
[中文](README.zh.md)

> Esta traducción cubre la descripción, las funciones y el inicio rápido. La
> configuración, la lista de proveedores, las variables de entorno y las notas
> para desarrolladores están en el [README en inglés](../../README.md).

Bebok es un agente de programación con IA local y con IDE integrado: un motor en Rust ejecuta el agente, sus herramientas, permisos y subagentes en tu equipo y solo se comunica con los proveedores de LLM que configures.

## Funciones de un vistazo

| Función | Qué hace |
|---|---|
| Agente y presets | El modelo elige las herramientas; presets `code` / `ask` / `plan` / `debug` / `orchestrator` y tus propios agentes. |
| Multiagente | Un orquestador delega en una flota de subagentes con límite de concurrencia y watchdog. |
| Autonomía ajustable | Desde solo lectura, pasando por reglas allow / ask / deny, hasta YOLO completo. |
| Preguntas en un diálogo | Si una petición es ambigua, el agente hace hasta 4 preguntas de opción múltiple en una ventana en lugar de adivinar (también con agentes CLI); las respuestas quedan en la transcripción. |
| Cualquier modelo | 12 proveedores integrados, catálogo models.dev, seguimiento de costes. |
| Agentes CLI | Claude Code, Codex, Copilot CLI, Grok y WorkBuddy como proveedores, controlados por los hooks de Bebok. |
| Navegador | Chromium por CDP, captcha delegado a ti, control de tu propio navegador mediante la extensión. |
| Conocimiento del código | Índice de código de texto completo, consultas AST, grafo de dependencias. |
| Documentos | PDF, Office, ODT, RTF y EPUB leídos como texto. |
| MCP y SSH | Usa servidores MCP y actúa como servidor MCP; shells SSH persistentes. |
| IDE | Explorer, panel Git, terminales, Xdebug, seguimiento de cambios con reversión. |
| Compartir | Enlace o QR, los invitados siguen en vivo, bloqueos de archivos. |
| Programación y batch | Prompts recurrentes; trabajos más baratos con la OpenRouter Batch API. |

## Funciones

### Chat
- Cada llamada a herramienta ocupa una línea; los turnos consecutivos solo de
  herramientas se agrupan con el consumo In/Out sumado.
- Puntos de nivel de seguridad (`safe` / `caution` / `dangerous` /
  `uncategorized`) con leyenda.
- Medidor de contexto, botón «Compact context» y compactación automática al 85 %.
- Enlaces inteligentes a archivos y referencias de línea (`a.rs:23`,
  `Foo.cs(23,5)`, `a.py#L23`, ...) que se abren en Preview o en el editor.
- Botones de copiar en bloques de código, comandos, rutas y mensajes.
- `ask_user`: el agente hace preguntas de opción múltiple en lugar de adivinar.
- Adjuntos: imágenes para modelos con visión, archivos de texto y documentos
  (PDF, Word, Excel, PowerPoint, ODT, EPUB, RTF).
- Nivel de «thinking» por sesión y un tour guiado en el primer arranque.

### Explorer (IDE integrado)
- Árbol que respeta `.gitignore`, vistas Project / Changes.
- Editor con Ctrl+S, ir a definición y Go to File.
- Autocompletado difuso (`gtUsr` encuentra `getUser`) con firmas.
- Find in Files ordenado por el índice de código, limitado opcionalmente a carpetas.
- Git gutter, historial de archivo y columna de blame.
- Archivos PDF y de Office como texto legible.
- **Xdebug** (PHP): puntos de interrupción, ejecución paso a paso, pila de
  llamadas, variables, watches, mapeo de rutas para ddev / Docker y túnel SSH.
  Ver [docs/xdebug.md](../xdebug.md).

### Paneles (cajón derecho, selección múltiple)
- **Session** - tokens, caché, coste, subagentes, modelos, servidores MCP, skills.
- **Git** - staged / unstaged / untracked, ramas con ahead/behind, log con diff,
  commit (amend), reset, stash, checkout, cherry-pick, fetch / pull / push, grafo de ramas.
- **Explorer**, **Terminal** (PTYs del motor + procesos en segundo plano),
  **Agents** (transcripción en vivo de subagentes), **Changes** (diff y revert),
  **Preview** (Markdown), **Browser**, **Batch**, **Debug**.

### Agentes y verificación
- Presets y agentes propios en archivos `*.md` (recarga en caliente).
- Delegación mediante `fleet` a la flota configurada, con límite de
  concurrencia, supervisión (`task_status` / `task_wait` / `task_cancel` /
  `task_report`) y un watchdog que reinicia subagentes atascados.
- Verificación autónoma del frontend con compuerta `Status: PASS` / `FAIL`;
  política de build y tests (`auto` / `ask` / `off`).
- Herramientas de navegador (Chrome/Edge/Chromium vía CDP), `browser_solve_captcha`,
  `bash` en segundo plano con espera de disponibilidad, sesiones `ssh`
  persistentes, prompts programados, trabajos batch de OpenRouter.

### Agentes CLI
- Claude Code, OpenAI Codex CLI, Grok Build y GitHub Copilot CLI como proveedores
  (`claude-cli/sonnet`, `codex-cli/<model>`, `copilot-cli/auto`).
- Detección y prueba en Ajustes > Providers; los perfiles gestionados aplican
  los permisos de Bebok mediante hooks y exponen sus herramientas como servidor MCP.
- Solo lectura por defecto; `bypassPermissions` nunca se usa.
  Detalles: [docs/cli-agents.md](../cli-agents.md).

### Compartir sesiones y colaboración
- Enlace con código QR (caducidad, aprobación de invitados, revocación) a través de un túnel ngrok.
- Los invitados siguen la sesión en el navegador o en Bebok (`bebok://join/...`).
- «Let guests collaborate»: presencia, bloqueos de archivos, chat anfitrión/invitado
  y negociación cuando dos agentes quieren el mismo archivo.
- El enlace es público: no compartas sesiones con secretos.

### Proyectos, proveedores, seguridad y más
- Registro de proyectos con grupos, sesiones en worktrees de git.
- Ajustes de proveedores basados en el catálogo models.dev, inicio de sesión de
  GitHub Copilot, reintentos con backoff, coste por sesión.
- Token de acceso, protección de rutas, ocultación de secretos, reglas de permisos.
- Índice de código local (tantivy), búsqueda AST, grafo de dependencias, mapa de código.
- Modo servidor MCP: `bebok-server mcp --project <dir>`.
- Estadísticas, vista Debug, skills, plugins, extensión de navegador,
  actualizaciones automáticas, interfaz en 12 idiomas.

## Comparación con otras herramientas

Bebok reúne ideas de Claude Code, Cursor, Aider, LiteLLM, Playwright MCP y otras herramientas, implementadas de forma nativa en Rust sin framework de LLM. Tabla completa de equivalencias y lo que Bebok no tiene: [README en inglés](../../README.md#how-bebok-compares).

## Capturas de pantalla

![Chat: llamadas a herramientas en filas de una línea y grupos, panel de sesión con tokens, coste y subagentes](../screenshots/chat-tool-groups.png)

![Panel Agents: subagentes en vivo de una ejecución del orquestador con modelo, duración y tokens](../screenshots/agents-panel.png)

![Explorer: vista Changes del árbol de trabajo git, editor con marcas del git gutter](../screenshots/explorer-changes.png)

![Panel Git: árbol de trabajo, commit, reset y ramas junto al chat](../screenshots/git-panel.png)

![Panel Changes con el diff de un archivo modificado por el agente](../screenshots/changes-diff.png)

![Ajustes > Providers: proveedores integrados, agentes CLI, clave API enmascarada](../screenshots/settings-providers.png)

![Ajustes > General: compartir sesiones mediante un túnel ngrok y colaboración con invitados](../screenshots/settings-sharing.png)

![Diálogo Share en el chat: caducidad de la invitación, aprobación de invitados, invitaciones e invitados](../screenshots/share-dialog.png)

![Menú contextual de una carpeta en el Explorer](../screenshots/context-menu-explorer.png)

## Descargas

Página de la versión: <https://github.com/henrykbrzoska/bebok/releases/latest>
(sumas de verificación en `SHA256SUMS.txt`). Instaladores para Windows x64,
Linux x64 (deb, AppImage, portable) y macOS (Apple silicon, Intel), además de un
`bebok-server` independiente. Las compilaciones **no están firmadas**: en macOS
clic derecho > Abrir; en Windows «Más información» > «Ejecutar de todas formas». Android: el `.apk` del cliente remoto (preview) se adjunta a la misma versión.

## Inicio rápido (desde el código fuente)

Requisitos: Rust >= 1.88, Node.js 22 (>= 20) + npm y, para la app de escritorio,
las dependencias de sistema de Tauri 2 ([tauri.app](https://tauri.app/start/prerequisites/)).

```bash
npm run doctor                    # comprueba herramientas y dependencias
npm run full-build-dev -- --open  # motor (debug) + ng serve, navegador ya conectado
npm run full-build-app            # motor release + sidecar + paquetes Tauri para este SO
```

## Licencia

AGPL-3.0-or-later - ver [LICENSE](../../LICENSE).
