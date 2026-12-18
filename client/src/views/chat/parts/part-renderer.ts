import { Component, computed, input } from '@angular/core';

import { Part, askUserRecord } from '../../../core/engine.dtos';
import { QuestionRecord } from '../../../ui/question-dialog/question-record';
import { ImagePartComponent } from './image-part';
import { FilePartComponent } from './file-part';
import { StatusPartComponent } from './status-part';
import { TextPartComponent } from './text-part';
import { ThinkingPartComponent } from './thinking-part';
import { ToolPartComponent } from './tool-part';
import { UsagePartComponent } from './usage-part';

@Component({
  selector: 'app-part-renderer',
  imports: [
    TextPartComponent,
    ThinkingPartComponent,
    ToolPartComponent,
    UsagePartComponent,
    ImagePartComponent,
    FilePartComponent,
    StatusPartComponent,
    QuestionRecord,
  ],
  template: `
    @switch (part().type) {
      @case ('text') {
        <app-text-part [part]="part()" />
      }
      @case ('thinking') {
        <app-thinking-part [part]="part()" />
      }
      @case ('tool') {
        @if (askRecord(); as rec) {
          <app-question-record [record]="rec" />
        } @else {
          <app-tool-part [part]="part()" [toolIndex]="toolIndex()" [taskLinks]="taskLinks()" />
        }
      }
      @case ('usage') {
        <app-usage-part [part]="part()" />
      }
      @case ('image') {
        <app-image-part [part]="part()" />
      }
      @case ('file') {
        <app-file-part [part]="part()" />
      }
      @case ('status') {
        <app-status-part [part]="part()" />
      }
    }
  `,
})
export class PartRendererComponent {
  readonly part = input.required<Part>();
  readonly toolIndex = input(-1);
  readonly taskLinks = input<Map<string, string>>(new Map());
  readonly askRecord = computed(() => askUserRecord(this.part()));
}
