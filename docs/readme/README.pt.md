# Bebok 1.17.2

[English](../../README.md) · [Polski](README.pl.md) · [Deutsch](README.de.md) ·
[Español](README.es.md) · [Français](README.fr.md) ·
[Italiano](README.it.md) · **Português** ·
[Українська](README.uk.md) · [हिन्दी](README.hi.md) ·
[日本語](README.ja.md) · [한국어](README.ko.md) ·
[中文](README.zh.md)

> Esta tradução cobre a descrição, as funcionalidades e o início rápido. A
> configuração, a lista de provedores, as variáveis de ambiente e as notas
> para desenvolvedores estão no [README em inglês](../../README.md).

O Bebok é um agente de programação com IA que roda localmente e inclui um IDE.
Um motor headless em Rust (axum + tokio, HTTP + SSE + WebSocket) gerencia
sessões, ferramentas, permissões, subagentes e configuração; um cliente
Angular leve o exibe. O cliente roda como aplicativo desktop (Tauri 2, motor
incluído como sidecar) ou no navegador, conectado a um motor iniciado por você.
Tudo roda na sua máquina; o único tráfego de rede vai para os provedores de LLM
que você configurar (e, se ativado, para o túnel de uma sessão compartilhada).

Em uma única janela:

- **Um agente que faz o trabalho** - presets `code` / `ask` / `plan` / `debug` /
  `orchestrator`, uma frota de subagentes paralelos com watchdog, verificação
  autônoma do frontend em um navegador real, servidores de desenvolvimento em
  segundo plano, SSH, MCP, skills e plugins.
- **Qualquer modelo** - 13 provedores HTTP integrados (OpenAI, Anthropic, Z.ai,
  xAI, DeepSeek, Google, Mistral, Groq, Qwen, OpenRouter, OpenCode Zen, Ollama,
  GitHub Copilot) e CLIs agênticas como provedores: Claude Code, OpenAI Codex
  CLI, Grok Build e GitHub Copilot CLI, todas operadas pelas ferramentas do Bebok.
- **Um IDE ao redor** - Explorer com editor, autocompletar difuso, git gutter,
  blame, Find in Files, visualizador PDF/Office e depurador Xdebug; um painel Git
  completo; terminais do próprio motor; rastreamento de alterações com diff e reversão.
- **Você no controle** - regras de permissão, níveis de segurança das
  ferramentas, um token por inicialização, proteção de caminhos, agentes CLI
  somente leitura por padrão.
- **Trabalho em conjunto** - compartilhe uma sessão por link ou QR code; os
  convidados acompanham ao vivo, enviam prompts, conversam com você e recebem
  bloqueios de arquivos com negociação de conflitos.

Roteiro: aplicativo Android (chat + acompanhamento remoto) em andamento - nada
foi lançado ainda.

## Capturas de tela

![Chat: chamadas de ferramentas em linhas únicas e grupos, painel de sessão com tokens, custo e subagentes](../screenshots/chat-tool-groups.png)

![Painel Agents: subagentes ao vivo de uma execução do orquestrador com modelo, duração e tokens](../screenshots/agents-panel.png)

![Explorer: visão Changes da árvore de trabalho git, editor com marcadores do git gutter](../screenshots/explorer-changes.png)

![Painel Git: árvore de trabalho, commit, reset e branches ao lado do chat](../screenshots/git-panel.png)

![Painel Changes com o diff de um arquivo modificado pelo agente](../screenshots/changes-diff.png)

![Configurações > Providers: provedores integrados, agentes CLI, chave de API mascarada](../screenshots/settings-providers.png)

![Configurações > General: compartilhamento de sessão por túnel ngrok e colaboração com convidados](../screenshots/settings-sharing.png)

![Janela Share no chat: validade do convite, aprovação de convidados, convites e convidados](../screenshots/share-dialog.png)

![Menu de contexto de uma pasta no Explorer](../screenshots/context-menu-explorer.png)

## Funcionalidades

### Chat
- Cada chamada de ferramenta ocupa uma linha; turnos consecutivos só de
  ferramentas formam um grupo com o consumo In/Out somado.
- Indicadores de nível de segurança (`safe` / `caution` / `dangerous` /
  `uncategorized`) com legenda.
- Medidor de contexto, botão “Compact context” e compactação automática em 85 %.
- Links inteligentes para arquivos e referências de linha (`a.rs:23`,
  `Foo.cs(23,5)`, `a.py#L23`, ...) abertos no Preview ou no editor.
- Botões de copiar em blocos de código, comandos, caminhos e mensagens.
- `ask_user`: o agente faz perguntas de múltipla escolha em vez de adivinhar.
- Anexos: imagens para modelos com visão, arquivos de texto e documentos (PDF,
  Word, Excel, PowerPoint, ODT, EPUB, RTF).
- Nível de “thinking” por sessão e um tour guiado na primeira execução.

### Explorer (IDE integrado)
- Árvore que respeita o `.gitignore`, visões Project / Changes.
- Editor com Ctrl+S, ir para definição e Go to File.
- Autocompletar difuso (`gtUsr` encontra `getUser`) com assinaturas.
- Find in Files ordenado pelo índice de código, opcionalmente limitado a pastas.
- Git gutter, histórico do arquivo e coluna de blame.
- Arquivos PDF e Office exibidos como texto.
- **Xdebug** (PHP): breakpoints, execução passo a passo, pilha de chamadas,
  variáveis, watches, mapeamento de caminhos para ddev / Docker e túnel SSH.
  Veja [docs/xdebug.md](../xdebug.md).

### Painéis (gaveta direita, seleção múltipla)
- **Session** - tokens, cache, custo, subagentes, modelos, servidores MCP, skills.
- **Git** - staged / unstaged / untracked, branches com ahead/behind, log com
  diff, commit (amend), reset, stash, checkout, cherry-pick, fetch / pull / push,
  grafo de branches.
- **Explorer**, **Terminal** (PTYs do motor + processos em segundo plano),
  **Agents** (transcrição ao vivo dos subagentes), **Changes** (diff e
  reversão), **Preview** (Markdown), **Browser**, **Batch**, **Debug**.

### Agentes e verificação
- Presets e agentes próprios em arquivos `*.md` (recarga automática).
- Delegação via `fleet` para a frota configurada, com limite de concorrência,
  supervisão (`task_status` / `task_wait` / `task_cancel` / `task_report`) e um
  watchdog que reinicia subagentes travados.
- Verificação autônoma do frontend com portão `Status: PASS` / `FAIL`; política
  de build e testes (`auto` / `ask` / `off`).
- Ferramentas de navegador (Chrome/Edge/Chromium via CDP), `browser_solve_captcha`,
  `bash` em segundo plano com espera de prontidão, sessões `ssh` persistentes,
  prompts agendados, jobs batch do OpenRouter.

### Agentes CLI
- Claude Code, OpenAI Codex CLI, Grok Build e GitHub Copilot CLI como provedores
  (`claude-cli/sonnet`, `codex-cli/<model>`, `copilot-cli/auto`).
- Detecção e teste em Configurações > Providers; perfis gerenciados aplicam as
  permissões do Bebok por hooks e expõem suas ferramentas como servidor MCP.
- Somente leitura por padrão; `bypassPermissions` nunca é usado.
  Detalhes: [docs/cli-agents.md](../cli-agents.md).

### Compartilhamento de sessão e colaboração
- Link de convite com QR code (validade, aprovação de convidados, revogação) por um túnel ngrok.
- Convidados acompanham no navegador ou no Bebok (`bebok://join/...`).
- “Let guests collaborate”: presença, bloqueios de arquivos, chat anfitrião/convidado
  e negociação quando dois agentes querem o mesmo arquivo.
- O link é público - não compartilhe sessões com segredos.

### Projetos, provedores, segurança e mais
- Registro de projetos com grupos, sessões em worktrees git.
- Configuração de provedores baseada no catálogo models.dev, login no GitHub
  Copilot, novas tentativas com backoff, custo por sessão.
- Token de acesso, proteção de caminhos, ocultação de segredos, regras de permissão.
- Índice de código local (tantivy), busca AST, grafo de dependências, mapa de código.
- Modo servidor MCP: `bebok-server mcp --project <dir>`.
- Estatísticas, visão Debug, skills, plugins, extensão de navegador,
  atualizações automáticas, interface em 12 idiomas.

## Downloads (1.17.2)

Página da versão: <https://github.com/henrykbrzoska/bebok/releases/tag/1.17.2>
(checksums em `SHA256SUMS.txt`). Instaladores para Windows x64, Linux x64 (deb,
AppImage, portátil) e macOS (Apple silicon, Intel), além de um `bebok-server`
independente. Os builds **não são assinados**: no macOS clique com o botão
direito > Abrir; no Windows “Mais informações” > “Executar assim mesmo”.

## Início rápido (a partir do código-fonte)

Requisitos: Rust >= 1.88, Node.js 22 (>= 20) + npm e, para o app desktop, as
dependências de sistema do Tauri 2 ([tauri.app](https://tauri.app/start/prerequisites/)).

```bash
npm run doctor                    # verifica ferramentas e dependências
npm run full-build-dev -- --open  # motor (debug) + ng serve, navegador já conectado
npm run full-build-app            # motor release + sidecar + pacotes Tauri para este SO
```

## Licença

AGPL-3.0-or-later - veja [LICENSE](../../LICENSE).
