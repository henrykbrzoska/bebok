
import {
  Component,
  ElementRef,
  OnDestroy,
  afterNextRender,
  input,
  output,
  viewChild,
} from '@angular/core';
import { createJSONEditor, Mode, type Content } from 'vanilla-jsoneditor';

function isJsonContent(content: Content): content is { json: unknown } {
  return (content as { json?: unknown }).json !== undefined;
}

@Component({
  selector: 'app-tree-json-editor',
  template: `<div #host class="tree-host"></div>`,
  styleUrl: './tree-json-editor.css',
})
export class TreeJsonEditor implements OnDestroy {
  private readonly host = viewChild.required<ElementRef<HTMLElement>>('host');

  readonly value = input<unknown>({});
  readonly changed = output<unknown>();

  private editor?: ReturnType<typeof createJSONEditor>;
  private lastPushed = '';
  private lastEmitted = '';

  constructor() {
    afterNextRender(() => {
      const initial = this.value() ?? {};
      this.lastPushed = JSON.stringify(initial);
      this.lastEmitted = this.lastPushed;
      this.editor = createJSONEditor({
        target: this.host().nativeElement as HTMLDivElement,
        props: {
          content: { json: initial },
          mode: Mode.tree,
          mainMenuBar: false,
          statusBar: false,
          indentation: 2,
          onChange: (content: Content) => {
            if (!isJsonContent(content)) return;
            const serialized = JSON.stringify(content.json);
            this.lastEmitted = serialized;
            this.changed.emit(content.json);
          },
        },
      });
    });
  }

  setValue(next: unknown): void {
    const serialized = JSON.stringify(next ?? {});
    if (serialized === this.lastEmitted || serialized === this.lastPushed) return;
    this.lastPushed = serialized;
    void this.editor?.update?.({ json: next ?? {} });
  }

  ngOnDestroy(): void {
    this.editor?.destroy();
    this.editor = undefined;
  }
}
