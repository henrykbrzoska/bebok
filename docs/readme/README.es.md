# Bebok 1.17.2

[English](../../README.md) · [Polski](README.pl.md) · [Deutsch](README.de.md) ·
**Español** · [Français](README.fr.md) ·
[Italiano](README.it.md) · [Português](README.pt.md) ·
[Українська](README.uk.md) · [हिन्दी](README.hi.md) ·
[日本語](README.ja.md) · [한국어](README.ko.md) ·
[中文](README.zh.md)

> Esta traducción cubre la descripción, las funciones y el inicio rápido. La
> configuración, la lista de proveedores, las variables de entorno y las notas
> para desarrolladores están en el [README en inglés](../../README.md).

Bebok es un agente de programación con IA que funciona en local y trae un IDE
integrado. Un motor headless en Rust (axum + tokio, HTTP + SSE + WebSocket)
gestiona sesiones, herramientas, permisos, subagentes y configuración; un
cliente Angular ligero lo muestra. El cliente se ejecuta como aplicación de
escritorio (Tauri 2, con el motor incluido como sidecar) o en el navegador
contra un motor que inicias tú. Todo se ejecuta en tu máquina; el único
tráfico de red va a los proveedores de LLM que configures (y, si lo activas,
al túnel de una sesión compartida).

En una sola ventana:

- **Un agente que hace el trabajo** - presets `code` / `ask` / `plan` / `debug` /
  `orchestrator`, una flota de subagentes en paralelo con watchdog, verificación
  autónoma del frontend en un navegador real, servidores de desarrollo en segundo
  plano, SSH, MCP, skills y plugins.
- **Cualquier modelo** - 13 proveedores HTTP integrados (OpenAI, Anthropic, Z.ai,
  xAI, DeepSeek, Google, Mistral, Groq, Qwen, OpenRouter, OpenCode Zen, Ollama,
  GitHub Copilot) y CLIs agénticas como proveedores: Claude Code, OpenAI Codex
  CLI, Grok Build y GitHub Copilot CLI, todas manejadas con las herramientas de Bebok.
- **Un IDE alrededor** - Explorer con editor, autocompletado difuso, git gutter,
  blame, Find in Files, visor PDF/Office y depurador Xdebug; un panel Git
  completo; terminales propios del motor; seguimiento de cambios con diff y revert.
- **Tú mantienes el control** - reglas de permisos, niveles de seguridad de las
  herramientas, un token por arranque, protección de rutas, agentes CLI de solo
  lectura por defecto.
- **Trabajo en equipo** - comparte una sesión con un enlace o código QR; los
  invitados la siguen en directo, envían prompts, chatean contigo y obtienen
  bloqueos de archivos con negociación de conflictos.

Hoja de ruta: aplicación Android (chat + seguimiento remoto) en desarrollo - aún
no hay nada publicado.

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

## Descargas (1.17.2)

Página de la versión: <https://github.com/henrykbrzoska/bebok/releases/tag/1.17.2>
(sumas de verificación en `SHA256SUMS.txt`). Instaladores para Windows x64,
Linux x64 (deb, AppImage, portable) y macOS (Apple silicon, Intel), además de un
`bebok-server` independiente. Las compilaciones **no están firmadas**: en macOS
clic derecho > Abrir; en Windows «Más información» > «Ejecutar de todas formas».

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
