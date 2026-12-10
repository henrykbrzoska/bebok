# Bebok 1.17.2

[English](../../README.md) · [Polski](README.pl.md) · [Deutsch](README.de.md) ·
[Español](README.es.md) · **Français** ·
[Italiano](README.it.md) · [Português](README.pt.md) ·
[Українська](README.uk.md) · [हिन्दी](README.hi.md) ·
[日本語](README.ja.md) · [한국어](README.ko.md) ·
[中文](README.zh.md)

> Cette traduction couvre la présentation, les fonctionnalités et le démarrage
> rapide. La configuration, la liste des fournisseurs, les variables
> d'environnement et les notes de développement sont dans le
> [README anglais](../../README.md).

Bebok est un agent de programmation IA local avec un IDE intégré. Un moteur
headless en Rust (axum + tokio, HTTP + SSE + WebSocket) gère les sessions, les
outils, les permissions, les sous-agents et la configuration ; un client
Angular léger l'affiche. Le client fonctionne comme application de bureau
(Tauri 2, moteur embarqué en sidecar) ou dans le navigateur avec un moteur que
vous lancez vous-même. Tout tourne sur votre machine ; le seul trafic réseau va
vers les fournisseurs LLM que vous configurez (et, si vous l'activez, vers le
tunnel d'une session partagée).

Dans une seule fenêtre :

- **Un agent qui fait le travail** - presets `code` / `ask` / `plan` / `debug` /
  `orchestrator`, une flotte de sous-agents parallèles avec watchdog,
  vérification autonome du frontend dans un vrai navigateur, serveurs de
  développement en arrière-plan, SSH, MCP, skills et plugins.
- **N'importe quel modèle** - 13 fournisseurs HTTP intégrés (OpenAI, Anthropic,
  Z.ai, xAI, DeepSeek, Google, Mistral, Groq, Qwen, OpenRouter, OpenCode Zen,
  Ollama, GitHub Copilot) et des CLI agentiques comme fournisseurs : Claude
  Code, OpenAI Codex CLI, Grok Build et GitHub Copilot CLI, tous pilotés via
  les outils de Bebok.
- **Un IDE autour** - Explorer avec éditeur, autocomplétion floue, git gutter,
  blame, Find in Files, visionneuse PDF/Office et débogueur Xdebug ; un panneau
  Git complet ; des terminaux gérés par le moteur ; suivi des modifications avec
  diff et annulation.
- **Vous gardez le contrôle** - règles de permissions, niveaux de sécurité des
  outils, un jeton par lancement, protection des chemins, agents CLI en lecture
  seule par défaut.
- **Travailler ensemble** - partagez une session par lien ou QR code ; les
  invités suivent en direct, envoient des prompts, discutent avec vous et
  obtiennent des verrous de fichiers avec négociation des conflits.

Feuille de route : application Android (chat + suivi à distance) en cours -
rien n'est encore publié.

## Captures d'écran

![Chat : appels d'outils réduits en lignes et groupes, panneau de session avec tokens, coût et sous-agents](../screenshots/chat-tool-groups.png)

![Panneau Agents : sous-agents en direct d'un orchestrateur avec modèle, durée et tokens](../screenshots/agents-panel.png)

![Explorer : vue Changes de l'arbre de travail git, éditeur avec marqueurs du git gutter](../screenshots/explorer-changes.png)

![Panneau Git : arbre de travail, commit, reset et branches à côté du chat](../screenshots/git-panel.png)

![Panneau Changes avec le diff d'un fichier modifié par l'agent](../screenshots/changes-diff.png)

![Paramètres > Providers : fournisseurs intégrés, agents CLI, clé API masquée](../screenshots/settings-providers.png)

![Paramètres > General : partage de session via un tunnel ngrok et collaboration avec les invités](../screenshots/settings-sharing.png)

![Fenêtre Share dans le chat : durée de l'invitation, approbation des invités, invitations et invités](../screenshots/share-dialog.png)

![Menu contextuel d'un dossier dans l'Explorer](../screenshots/context-menu-explorer.png)

## Fonctionnalités

### Chat
- Chaque appel d'outil tient sur une ligne ; les tours consécutifs composés
  uniquement d'outils sont regroupés avec la consommation In/Out cumulée.
- Pastilles de niveau de sécurité (`safe` / `caution` / `dangerous` /
  `uncategorized`) avec légende.
- Jauge de contexte, bouton « Compact context » et compactage automatique à 85 %.
- Liens de fichiers intelligents et références de ligne (`a.rs:23`,
  `Foo.cs(23,5)`, `a.py#L23`, ...) ouverts dans Preview ou l'éditeur.
- Boutons de copie sur les blocs de code, commandes, chemins et messages.
- `ask_user` : l'agent pose des questions à choix multiples au lieu de deviner.
- Pièces jointes : images pour les modèles avec vision, fichiers texte et
  documents (PDF, Word, Excel, PowerPoint, ODT, EPUB, RTF).
- Niveau de « thinking » par session et visite guidée au premier lancement.

### Explorer (IDE intégré)
- Arbre respectant `.gitignore`, vues Project / Changes.
- Éditeur avec Ctrl+S, aller à la définition et Go to File.
- Autocomplétion floue (`gtUsr` trouve `getUser`) avec signatures.
- Find in Files classé par l'index de code, limitable aux dossiers choisis.
- Git gutter, historique de fichier et colonne blame.
- Fichiers PDF et Office affichés en texte.
- **Xdebug** (PHP) : points d'arrêt, pas à pas, pile d'appels, variables,
  watches, correspondances de chemins pour ddev / Docker et tunnel SSH.
  Voir [docs/xdebug.md](../xdebug.md).

### Panneaux (tiroir droit, sélection multiple)
- **Session** - tokens, cache, coût, sous-agents, modèles, serveurs MCP, skills.
- **Git** - staged / unstaged / untracked, branches avec ahead/behind, log avec
  diff, commit (amend), reset, stash, checkout, cherry-pick, fetch / pull / push,
  graphe des branches.
- **Explorer**, **Terminal** (PTY du moteur + processus d'arrière-plan),
  **Agents** (transcription en direct des sous-agents), **Changes** (diff et
  annulation), **Preview** (Markdown), **Browser**, **Batch**, **Debug**.

### Agents et vérification
- Presets et agents personnalisés en fichiers `*.md` (rechargement à chaud).
- Délégation via `fleet` vers la flotte configurée, avec limite de concurrence,
  supervision (`task_status` / `task_wait` / `task_cancel` / `task_report`) et
  un watchdog qui redémarre les sous-agents bloqués.
- Vérification autonome du frontend avec porte `Status: PASS` / `FAIL` ;
  politique de build et de tests (`auto` / `ask` / `off`).
- Outils de navigateur (Chrome/Edge/Chromium via CDP), `browser_solve_captcha`,
  `bash` en arrière-plan avec attente de disponibilité, sessions `ssh`
  persistantes, prompts planifiés, jobs batch OpenRouter.

### Agents CLI
- Claude Code, OpenAI Codex CLI, Grok Build et GitHub Copilot CLI comme
  fournisseurs (`claude-cli/sonnet`, `codex-cli/<model>`, `copilot-cli/auto`).
- Détection et test dans Paramètres > Providers ; les profils gérés appliquent
  les permissions de Bebok via des hooks et exposent ses outils comme serveur MCP.
- Lecture seule par défaut ; `bypassPermissions` n'est jamais utilisé.
  Détails : [docs/cli-agents.md](../cli-agents.md).

### Partage de session et collaboration
- Lien d'invitation avec QR code (expiration, approbation des invités,
  révocation) via un tunnel ngrok.
- Les invités suivent dans le navigateur ou dans Bebok (`bebok://join/...`).
- « Let guests collaborate » : présence, verrous de fichiers, chat hôte/invité
  et négociation quand deux agents veulent le même fichier.
- Le lien est public - ne partagez pas une session contenant des secrets.

### Projets, fournisseurs, sécurité et plus
- Registre de projets avec groupes, sessions dans des worktrees git.
- Paramètres des fournisseurs basés sur le catalogue models.dev, connexion
  GitHub Copilot, nouvelles tentatives avec backoff, coût par session.
- Jeton d'accès, protection des chemins, masquage des secrets, règles de permissions.
- Index de code local (tantivy), recherche AST, graphe de dépendances, carte du code.
- Mode serveur MCP : `bebok-server mcp --project <dir>`.
- Statistiques, vue Debug, skills, plugins, extension de navigateur, mises à
  jour automatiques, interface en 12 langues.

## Téléchargements (1.17.2)

Page de version : <https://github.com/henrykbrzoska/bebok/releases/tag/1.17.2>
(sommes de contrôle dans `SHA256SUMS.txt`). Installeurs pour Windows x64, Linux
x64 (deb, AppImage, portable) et macOS (Apple silicon, Intel), plus un
`bebok-server` autonome. Les builds **ne sont pas signés** : sur macOS clic
droit > Ouvrir ; sur Windows « Informations complémentaires » > « Exécuter quand même ».

## Démarrage rapide (depuis les sources)

Prérequis : Rust >= 1.88, Node.js 22 (>= 20) + npm et, pour l'application de
bureau, les dépendances système de Tauri 2 ([tauri.app](https://tauri.app/start/prerequisites/)).

```bash
npm run doctor                    # vérifie les outils et dépendances
npm run full-build-dev -- --open  # moteur (debug) + ng serve, navigateur déjà connecté
npm run full-build-app            # moteur release + sidecar + paquets Tauri pour cet OS
```

## Licence

AGPL-3.0-or-later - voir [LICENSE](../../LICENSE).
