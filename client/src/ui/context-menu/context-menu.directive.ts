
import { Directive, HostListener, inject, input } from '@angular/core';

import { ContextMenuService } from './context-menu.service';

@Directive({
  selector: '[appContextMenu]',
  standalone: true,
})
export class ContextMenuDirective {
  readonly appContextMenu = input.required<string>();
  readonly appContextMenuData = input<unknown>(undefined);
  readonly appContextMenuEnabled = input(true);

  private readonly menus = inject(ContextMenuService);

  @HostListener('contextmenu', ['$event'])
  onContextMenu(event: MouseEvent): void {
    if (!this.appContextMenuEnabled()) {
      return;
    }
    this.menus.open(this.appContextMenu(), event, this.appContextMenuData());
  }
}
