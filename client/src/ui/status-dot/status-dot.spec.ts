
import { Component, provideZonelessChangeDetection } from '@angular/core';
import { TestBed } from '@angular/core/testing';

import { StatusDot } from './status-dot';

@Component({
  imports: [StatusDot],
  template: `
    <div class="clip" style="height: 40px; overflow: auto; position: static">
      @for (i of rows; track i) {
        <div style="height: 30px">
          <app-status-dot label="idle" tone="idle" [labelHidden]="true" />
        </div>
      }
    </div>
  `,
})
class HostCmp {
  readonly rows = Array.from({ length: 200 }, (_, i) => i);
}

describe('StatusDot (F9-1 hidden label containment)', () => {
  beforeEach(() => {
    TestBed.configureTestingModule({
      imports: [HostCmp],
      providers: [provideZonelessChangeDetection()],
    });
  });

  it('anchors the visually-hidden label to the dot, not to the document', () => {
    const fixture = TestBed.createComponent(HostCmp);
    fixture.detectChanges();
    const host = fixture.nativeElement as HTMLElement;
    const dot = host.querySelector('app-status-dot') as HTMLElement;
    expect(getComputedStyle(dot).position).toBe('relative');
    const label = host.querySelector('app-status-dot .label') as HTMLElement;
    expect(label.offsetParent).toBe(dot);
  });

  it('does not grow the document when 200 rows are scrolled out of a 40px list', () => {
    const before = document.documentElement.scrollHeight;
    const fixture = TestBed.createComponent(HostCmp);
    fixture.detectChanges();
    const host = fixture.nativeElement as HTMLElement;
    const labels = host.querySelectorAll('app-status-dot .label');
    expect(labels.length).toBe(200);
    const grown = document.documentElement.scrollHeight - before;
    expect(grown).toBeLessThan(200);
  });
});
