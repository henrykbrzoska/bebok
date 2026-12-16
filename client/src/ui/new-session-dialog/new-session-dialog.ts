
import { ChangeDetectionStrategy, Component, computed, effect, inject, signal, untracked } from '@angular/core';
import { FormsModule } from '@angular/forms';
import { Router } from '@angular/router';

import { AgentInfo, ProjectGitInfo, WorktreeSpec } from '../../core/engine.dtos';
import { EngineClient } from '../../core/engine-client.service';
import { selectableModels } from '../../core/model-list';
import { ModelSelect } from '../model-select/model-select';
import { ProjectsStore } from '../../core/projects.store';
import { I18nService } from '../../i18n/i18n.service';
import { ProjectSessionsStore } from '../shell/project-sessions.store';
import { NewSessionDialogStore } from './new-session-dialog.store';

/** Mirrors `bebok_core::git::validate_branch` closely enough to catch typos before the round trip. */
export const BRANCH_PATTERN = /^(?![-./])(?!.*(\.\.|\/\/|@\{))[A-Za-z0-9._/-]+(?<![./])(?<!\.lock)$/;

export function isValidBranch(branch: string): boolean {
  if (!BRANCH_PATTERN.test(branch)) {
    return false;
  }
  return branch.split('/').every((segment) => segment.length > 0 && !segment.startsWith('.'));
}

/** `bebok/session-<6 base36 chars>` - unique enough per project, readable in `git branch`. */
export function defaultBranchName(): string {
  const id = Math.random().toString(36).slice(2, 8).padEnd(6, '0');
  return `bebok/session-${id}`;
}

@Component({
  selector: 'app-new-session-dialog',
  changeDetection: ChangeDetectionStrategy.OnPush,
  imports: [FormsModule, ModelSelect],
  templateUrl: './new-session-dialog.html',
  styleUrl: './new-session-dialog.css',
  host: { '(document:keydown)': 'onDocumentKeydown($event)' },
})
export class NewSessionDialog {
  private readonly store = inject(NewSessionDialogStore);
  private readonly engine = inject(EngineClient);
  private readonly projects = inject(ProjectsStore);
  private readonly project = inject(ProjectSessionsStore);
  private readonly router = inject(Router);
  private readonly i18n = inject(I18nService);

  readonly t = this.i18n.t.bind(this.i18n);
  readonly request = this.store.request;
  readonly open = computed(() => this.request() !== null);
  readonly directory = computed(() => this.request()?.directory ?? null);

  readonly agents = this.project.agents;
  readonly agentFilter = signal('');
  readonly filteredAgents = computed(() => {
    const needle = this.agentFilter().trim().toLowerCase();
    const list = this.agents();
    if (!needle) {
      return list;
    }
    return list.filter(
      (a) => a.name.toLowerCase().includes(needle) || (a.description ?? '').toLowerCase().includes(needle),
    );
  });
  readonly selectedAgent = signal('code');
  readonly models = signal<string[]>([]);
  readonly selectedModel = signal('');

  readonly useWorktree = signal(false);
  readonly branch = signal('');
  readonly base = signal('');

  readonly projectEntry = computed(() => this.projects.findByPath(this.directory()));
  readonly git = signal<ProjectGitInfo | null>(null);
  readonly gitLoading = signal(false);
  readonly worktreeAvailable = computed(() => this.projectEntry() !== null && this.git()?.is_repo === true);
  readonly worktreeHint = computed(() => {
    if (!this.projectEntry()) {
      return this.t('newSession.worktreeNoProject');
    }
    if (this.gitLoading()) {
      return this.t('newSession.gitLoading');
    }
    if (!this.git()?.is_repo) {
      return this.t('newSession.worktreeUnavailable');
    }
    return this.t('newSession.worktreeHint');
  });
  readonly branchValid = computed(() => !this.useWorktree() || isValidBranch(this.branch().trim()));
  readonly canCreate = computed(() => {
    const dir = this.directory();
    const isGlobalMode = dir === '' && this.selectedAgent() === 'hub';
    return (dir !== '' || isGlobalMode) && !this.creating() && this.branchValid();
  });

  readonly creating = signal(false);
  readonly error = signal<string | null>(null);

  private loadSeq = 0;

  constructor() {
    effect(() => {
      const request = this.request();
      untracked(() => {
        if (request) {
          void this.prepare(request.directory, request.agent);
        }
      });
    });
  }

  onDocumentKeydown(event: KeyboardEvent): void {
    if (event.key === 'Escape' && this.open() && !this.creating()) {
      event.preventDefault();
      this.close();
    }
  }

  close(): void {
    if (this.creating()) {
      return;
    }
    this.store.close();
  }

  worktreeSpec(): WorktreeSpec | null {
    if (!this.useWorktree()) {
      return null;
    }
    const branch = this.branch().trim();
    const base = this.base().trim();
    return base ? { branch, base } : { branch };
  }

  async create(): Promise<void> {
    const directory = this.directory();
    const isGlobalMode = directory === '' && this.selectedAgent() === 'hub';
    if (!isGlobalMode && !directory) {
      return;
    }
    if (!this.canCreate()) {
      return;
    }
    this.creating.set(true);
    this.error.set(null);
    try {
      const model = this.selectedModel().trim();
      const created = await this.engine.createSession(
        directory,
        this.selectedAgent(),
        model || undefined,
        this.worktreeSpec() ?? undefined,
      );
      this.store.close();
      await this.project.refresh();
      await this.router.navigate(['/chat', created.sessionID]);
    } catch (err) {
      this.error.set(err instanceof Error ? err.message : String(err));
    } finally {
      this.creating.set(false);
    }
  }

  private async prepare(directory: string, agent?: string): Promise<void> {
    const seq = ++this.loadSeq;
    this.error.set(null);
    this.creating.set(false);
    this.selectedAgent.set(agent || this.agents()[0]?.name || 'code');
    this.selectedModel.set('');
    this.models.set([]);
    this.useWorktree.set(false);
    this.branch.set(defaultBranchName());
    this.base.set('');
    this.git.set(null);

    const entry = this.projectEntry();
    const isGlobalMode = directory === '' && this.selectedAgent() === 'hub';
    this.gitLoading.set(!isGlobalMode && entry !== null);
    const [models, git] = await Promise.all([
      this.loadModels(directory),
      isGlobalMode ? Promise.resolve(null) : (entry ? this.engine.projectGit(entry.id).catch(() => null) : Promise.resolve(null)),
    ]);
    if (seq !== this.loadSeq) {
      return;
    }
    this.models.set(models);
    this.git.set(git);
    this.gitLoading.set(false);
    if (git?.branch && !this.base()) {
      this.base.set(git.branch);
    }
  }

  private async loadModels(directory: string): Promise<string[]> {
    if (directory === '') {
      return [];
    }
    try {
      const cfg = await this.engine.getConfig(directory);
      return selectableModels(cfg.providers);
    } catch {
      return [];
    }
  }
}
