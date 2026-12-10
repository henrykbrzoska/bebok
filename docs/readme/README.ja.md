# Bebok 1.17.2

[English](../../README.md) · [Polski](README.pl.md) · [Deutsch](README.de.md) ·
[Español](README.es.md) · [Français](README.fr.md) ·
[Italiano](README.it.md) · [Português](README.pt.md) ·
[Українська](README.uk.md) · [हिन्दी](README.hi.md) ·
**日本語** · [한국어](README.ko.md) ·
[中文](README.zh.md)

> この翻訳は概要・機能・クイックスタートを扱います。設定、プロバイダー一覧、
> 環境変数、開発者向けの情報は[英語版 README](../../README.md) を参照してください。

Bebok は IDE を内蔵したローカルファーストの AI コーディングエージェントです。
Rust 製のヘッドレスエンジン（axum + tokio、HTTP + SSE + WebSocket）がセッション、
ツール、権限、サブエージェント、設定を管理し、軽量な Angular クライアントが
それを表示します。クライアントはデスクトップアプリ（Tauri 2、エンジンを sidecar
として同梱）としても、自分で起動したエンジンに接続するブラウザーでも動作します。
すべてはあなたのマシン上で動き、ネットワーク通信は設定した LLM プロバイダー
（および有効にした場合は共有セッションのトンネル）にのみ行われます。

ひとつのウィンドウで:

- **仕事をこなすエージェント** - `code` / `ask` / `plan` / `debug` /
  `orchestrator` プリセット、watchdog 付きの並列サブエージェント群、実ブラウザー
  での自律的なフロントエンド検証、バックグラウンドの開発サーバー、SSH、MCP、
  スキル、プラグイン。
- **あらゆるモデル** - 13 の組み込み HTTP プロバイダー（OpenAI、Anthropic、Z.ai、
  xAI、DeepSeek、Google、Mistral、Groq、Qwen、OpenRouter、OpenCode Zen、Ollama、
  GitHub Copilot）に加え、エージェント型 CLI もプロバイダーとして利用可能:
  Claude Code、OpenAI Codex CLI、Grok Build、GitHub Copilot CLI。いずれも Bebok
  自身のツールで動かします。
- **周囲を囲む IDE** - エディター付き Explorer、あいまい補完、git gutter、blame、
  Find in Files、PDF/Office ビューアー、Xdebug デバッガー。フル機能の Git パネル、
  エンジンが管理するターミナル、diff と元に戻す機能付きの変更追跡。
- **主導権はあなたに** - 権限ルール、ツールの安全レベル、起動ごとのトークン、
  パスガード、CLI エージェントはデフォルトで読み取り専用。
- **共同作業** - リンクや QR コードでセッションを共有。ゲストはライブで閲覧し、
  プロンプトを送り、チャットし、競合交渉付きのファイルロックを取得できます。

ロードマップ: Android アプリ（チャット + リモート閲覧）を開発中。まだリリースは
ありません。

## スクリーンショット

![チャット: 1 行の行とグループにまとめられたツール呼び出し、トークン・コスト・サブエージェントを表示するセッションパネル](../screenshots/chat-tool-groups.png)

![Agents パネル: オーケストレーター実行中のサブエージェントとモデル、所要時間、トークン](../screenshots/agents-panel.png)

![Explorer: git 作業ツリーの Changes ビュー、git gutter マーカー付きエディター](../screenshots/explorer-changes.png)

![Git パネル: チャットの横に作業ツリー、commit、reset、ブランチ](../screenshots/git-panel.png)

![エージェントが変更したファイルの diff を表示する Changes パネル](../screenshots/changes-diff.png)

![設定 > Providers: 組み込みプロバイダー、CLI エージェント、マスクされた API キー](../screenshots/settings-providers.png)

![設定 > General: ngrok トンネルによるセッション共有とゲストとの共同作業](../screenshots/settings-sharing.png)

![チャットの Share ダイアログ: 招待の有効期限、ゲスト承認、招待とゲスト](../screenshots/share-dialog.png)

![Explorer のフォルダーの右クリックメニュー](../screenshots/context-menu-explorer.png)

## 機能

### チャット
- ツール呼び出しはそれぞれ 1 行に。ツールのみのターンが続くと、In/Out 使用量を
  合算した 1 つのグループにまとまります。
- ツール呼び出しごとの安全レベル表示（`safe` / `caution` / `dangerous` /
  `uncategorized`）と凡例。
- コンテキストメーター、「Compact context」ボタン、85 % での自動圧縮。
- スマートなファイルリンクと行参照（`a.rs:23`、`Foo.cs(23,5)`、`a.py#L23` など）を
  Preview またはエディターで開けます。
- コードブロック、コマンド、パス、メッセージにコピーボタン。
- `ask_user`: エージェントは推測せずに選択式の質問をします。
- 添付: ビジョンモデル向けの画像、テキストファイル、ドキュメント（PDF、Word、
  Excel、PowerPoint、ODT、EPUB、RTF）。
- セッションごとの thinking レベルと初回起動時のガイドツアー。

### Explorer（内蔵 IDE）
- `.gitignore` を考慮したツリー、Project / Changes ビュー。
- Ctrl+S、定義へ移動、Go to File に対応したエディター。
- シグネチャ表示付きのあいまい補完（`gtUsr` で `getUser` が見つかる）。
- コードインデックスで順位付けされる Find in Files。選択したフォルダーに限定可能。
- Git gutter、ファイル履歴、blame 列。
- PDF や Office ファイルをテキストとして表示。
- **Xdebug**（PHP）: ブレークポイント、ステップ実行、コールスタック、変数、
  ウォッチ、ddev / Docker 向けパスマッピング、SSH トンネル。
  [docs/xdebug.md](../xdebug.md) を参照。

### パネル（右ドロワー、複数選択可）
- **Session** - トークン、キャッシュ、コスト、サブエージェント、モデル、MCP サーバー、スキル。
- **Git** - staged / unstaged / untracked、ahead/behind 付きブランチ、diff 付きログ、
  commit（amend）、reset、stash、checkout、cherry-pick、fetch / pull / push、ブランチグラフ。
- **Explorer**、**Terminal**（エンジンの PTY + バックグラウンドプロセス）、
  **Agents**（サブエージェントのライブトランスクリプト）、**Changes**（diff と元に戻す）、
  **Preview**（Markdown）、**Browser**、**Batch**、**Debug**。

### エージェントと検証
- プリセットと `*.md` ファイルによる独自エージェント（ホットリロード）。
- 設定したフリートへ `fleet` で委任。同時実行数の上限、監視（`task_status` /
  `task_wait` / `task_cancel` / `task_report`）、停滞したサブエージェントを
  再起動する watchdog。
- `Status: PASS` / `FAIL` ゲート付きの自律的フロントエンド検証。ビルドとテストの
  ポリシー（`auto` / `ask` / `off`）。
- ブラウザーツール（CDP 経由の Chrome/Edge/Chromium）、`browser_solve_captcha`、
  準備完了を待てるバックグラウンド `bash`、永続的な `ssh` セッション、
  スケジュールされたプロンプト、OpenRouter のバッチジョブ。

### CLI エージェント
- Claude Code、OpenAI Codex CLI、Grok Build、GitHub Copilot CLI をプロバイダーとして
  利用（`claude-cli/sonnet`、`codex-cli/<model>`、`copilot-cli/auto`）。
- 設定 > Providers で検出とテスト。管理プロファイルはフック経由で Bebok の権限を
  適用し、Bebok のツールを MCP サーバーとして提供します。
- デフォルトは読み取り専用。`bypassPermissions` は決して使用しません。
  詳細: [docs/cli-agents.md](../cli-agents.md)。

### セッション共有と共同作業
- ngrok トンネル経由の QR コード付き招待リンク（有効期限、ゲスト承認、取り消し）。
- ゲストはブラウザーまたは Bebok（`bebok://join/...`）で閲覧。
- 「Let guests collaborate」: 在席状況、ファイルロック、ホストとゲストのチャット、
  2 つのエージェントが同じファイルを必要とした場合の交渉。
- リンクは公開されます。秘密情報を含むセッションは共有しないでください。

### プロジェクト、プロバイダー、セキュリティほか
- グループ付きプロジェクト登録、git worktree でのセッション。
- models.dev カタログに基づくプロバイダー設定、GitHub Copilot ログイン、
  バックオフ付きリトライ、セッションごとのコスト。
- アクセストークン、パスガード、秘密情報のマスク、権限ルール。
- ローカルコードインデックス（tantivy）、AST 検索、依存関係グラフ、コードマップ。
- MCP サーバーモード: `bebok-server mcp --project <dir>`。
- 統計、Debug ビュー、スキル、プラグイン、ブラウザー拡張機能、自動更新、
  12 言語の UI。

## ダウンロード（1.17.2）

リリースページ: <https://github.com/henrykbrzoska/bebok/releases/tag/1.17.2>
（チェックサムは `SHA256SUMS.txt`）。Windows x64、Linux x64（deb、AppImage、
ポータブル）、macOS（Apple silicon、Intel）向けインストーラーと単体の
`bebok-server`。ビルドは**署名されていません**: macOS では右クリック > 開く、
Windows では「詳細情報」>「実行」。

## クイックスタート（ソースから）

必要なもの: Rust >= 1.88、Node.js 22（>= 20）+ npm、デスクトップアプリには
Tauri 2 のシステム依存関係（[tauri.app](https://tauri.app/start/prerequisites/)）。

```bash
npm run doctor                    # ツールと依存関係を確認
npm run full-build-dev -- --open  # エンジン (debug) + ng serve、ブラウザーは接続済み
npm run full-build-app            # エンジン release + sidecar + この OS 向け Tauri パッケージ
```

## ライセンス

AGPL-3.0-or-later - [LICENSE](../../LICENSE) を参照。
