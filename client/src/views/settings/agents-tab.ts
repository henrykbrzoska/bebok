
import { Component, computed, effect, inject, signal } from '@angular/core';
import { FormsModule } from '@angular/forms';

import { AgentInfo } from '../../core/engine.dtos';
import { EngineClient } from '../../core/engine-client.service';
import { I18nService } from '../../i18n/i18n.service';
import { ModelSelect } from '../../ui/model-select/model-select';
import { FrontendVerifyCard } from './frontend-verify';
import { DelegationBlock } from './delegation-block';
import { BuildTestPolicyCard } from './build-test-policy';
import { SettingsStore } from './settings.store';

@Component({
  selector: 'app-settings-agents',
  imports: [FormsModule, ModelSelect, FrontendVerifyCard, DelegationBlock, BuildTestPolicyCard],
  templateUrl: './agents-tab.html',
  styleUrls: ['./settings-shared.css', './agents-tab.css'],
})
export class AgentsTab {
  private readonly i18n = inject(I18nService);
  private readonly engine = inject(EngineClient);

  readonly store = inject(SettingsStore);
  readonly t = this.i18n.t.bind(this.i18n);

  readonly promptText = signal('');
  readonly promptLoading = signal(false);

  readonly agentFilter = signal('');
  readonly agents = computed<AgentInfo[]>(() => this.store.config()?.agents ?? []);
  readonly filteredAgents = computed<AgentInfo[]>(() => {
    const needle = this.agentFilter().trim().toLowerCase();
    const list = this.agents();
    if (!needle) {
      return list;
    }
    return list.filter(
      (a) => a.name.toLowerCase().includes(needle) || (a.description ?? '').toLowerCase().includes(needle),
    );
  });

  readonly selected = computed<AgentInfo | null>(
    () => this.agents().find((a) => a.name === this.store.selectedAgent()) ?? null,
  );

  readonly isType = computed(() => {
    const agent = this.selected();
    return !!agent && this.store.agentTypes.includes(agent.name);
  });

  constructor() {
    effect(() => {
      const agent = this.store.selectedAgent();
      if (agent) {
        void this.loadPrompt(agent);
      } else {
        this.promptText.set('');
      }
    });
  }

  select(name: string): void {
    this.store.selectedAgent.set(name);
  }

  modelOverride(): string {
    const agent = this.selected();
    return agent ? this.store.typeModelFor(agent.name) : '';
  }

  setModelOverride(value: string): void {
    const agent = this.selected();
    if (agent) {
      this.store.setTypeModel(agent.name, value);
    }
  }

  agentFilePath(name: string): string {
    return `.bebok/agent/${name}.md`;
  }

  async saveAgent(): Promise<void> {
    const agent = this.selected();
    const dir = this.store.directory();
    if (!agent || !dir) {
      return;
    }
    const text = this.promptText().trim();
    if (text.length > 0) {
      try {
        await this.engine.fsFileWrite(dir, this.agentFilePath(agent.name), `${text}\n`);
      } catch (err) {
        this.store.error.set(this.store.describe(err));
        return;
      }
    }
    await this.store.saveTypeModels();
  }

  addFromFile(): void {
    this.promptText.set(
      ['---', 'name: my-agent', 'description: ', 'model: ', '---', '', ''].join('\n'),
    );
  }

  private async loadPrompt(name: string): Promise<void> {
    const dir = this.store.directory();
    if (!dir) {
      return;
    }
    this.promptLoading.set(true);
    try {
      const res = await this.engine.fsFile(dir, this.agentFilePath(name));
      this.promptText.set(res.content);
    } catch {
      this.promptText.set('');
    } finally {
      this.promptLoading.set(false);
    }
  }
}
