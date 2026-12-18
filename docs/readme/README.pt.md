# Bebok

[English](../../README.md) · [Polski](README.pl.md) · [Deutsch](README.de.md) ·
[Español](README.es.md) · [Français](README.fr.md) ·
[Italiano](README.it.md) · **Português** ·
[Українська](README.uk.md) · [हिन्दी](README.hi.md) ·
[日本語](README.ja.md) · [한국어](README.ko.md) ·
[中文](README.zh.md)

> Esta tradução cobre a descrição, as funcionalidades e o início rápido. A
> configuração, a lista de provedores, as variáveis de ambiente e as notas
> para desenvolvedores estão no [README em inglês](../../README.md).

Bebok é um agente de programação com IA local e IDE integrada: um motor em Rust executa o agente, suas ferramentas, permissões e subagentes na sua máquina e só se comunica com os provedores de LLM que você configurar.

## Funcionalidades em resumo

| Funcionalidade | O que faz |
|---|---|
| Agente e presets | O modelo escolhe as ferramentas; presets `code` / `ask` / `plan` / `debug` / `orchestrator` e seus próprios agentes. |
| Multiagente | Um orquestrador delega a uma frota de subagentes com limite de concorrência e watchdog. |
| Autonomia ajustável | De somente leitura, passando por regras allow / ask / deny, até o YOLO completo. |
| Perguntas em um diálogo | Quando um pedido é ambíguo, o agente faz até 4 perguntas de múltipla escolha em uma janela em vez de adivinhar (também com agentes CLI); as respostas ficam na transcrição. |
| Qualquer modelo | 12 provedores integrados, catálogo models.dev, controle de custos. |
| Agentes CLI | Claude Code, Codex, Copilot CLI, Grok e WorkBuddy como provedores, controlados pelos hooks do Bebok. |
| Navegador | Chromium via CDP, captcha repassado a você, controle do seu próprio navegador pela extensão. |
| Conhecimento do código | Índice de código de texto completo, consultas AST, grafo de dependências. |
| Documentos | PDF, Office, ODT, RTF e EPUB lidos como texto. |
| MCP e SSH | Usa servidores MCP e atua como servidor MCP; shells SSH persistentes. |
| IDE | Explorer, painel Git, terminais, Xdebug, rastreamento de alterações com reversão. |
| Compartilhamento | Link ou QR, convidados acompanham ao vivo, bloqueios de arquivos. |
| Agendamentos e batch | Prompts recorrentes; tarefas mais baratas pela OpenRouter Batch API. |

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

## Comparação com outras ferramentas

O Bebok reúne ideias do Claude Code, Cursor, Aider, LiteLLM, Playwright MCP e outras ferramentas, implementadas nativamente em Rust sem framework de LLM. Tabela completa de equivalências e o que o Bebok não tem: [README em inglês](../../README.md#how-bebok-compares).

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

## Downloads

Página da versão: <https://github.com/henrykbrzoska/bebok/releases/latest>
(checksums em `SHA256SUMS.txt`). Instaladores para Windows x64, Linux x64 (deb,
AppImage, portátil) e macOS (Apple silicon, Intel), além de um `bebok-server`
independente. Os builds **não são assinados**: no macOS clique com o botão
direito > Abrir; no Windows “Mais informações” > “Executar assim mesmo”. Android: o `.apk` do cliente remoto (preview) está anexado à mesma versão.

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
