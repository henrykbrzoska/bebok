
import { ChangeDetectionStrategy, Component, afterNextRender, computed, inject } from '@angular/core';
import { RouterOutlet } from '@angular/router';

import { isCapacitorShell } from '../../core/transport.strategy';
import { TutorialStore } from '../../core/tutorial.store';
import { CommandPalette } from '../command-palette/command-palette';
import { ContextMenuComponent } from '../context-menu/context-menu';
import { DirectoryBrowser } from '../directory-browser/directory-browser';
import { ProjectSwitcher } from '../project-switcher/project-switcher';
import { ReconnectBanner } from '../reconnect-banner/reconnect-banner';
import { DrawerAutoReveal } from '../right-drawer/drawer-auto-reveal.service';
import { RightDrawer } from '../right-drawer/right-drawer';
import { MobileTabs } from '../mobile-tabs/mobile-tabs';
import { NewSessionDialog } from '../new-session-dialog/new-session-dialog';
import { Sidebar } from '../sidebar/sidebar';
import { Topbar } from '../topbar/topbar';
import { UpdateBanner } from '../update-banner/update-banner';
import { ShellStore } from './shell.store';

@Component({
  selector: 'app-shell',
  changeDetection: ChangeDetectionStrategy.OnPush,
  imports: [
    RouterOutlet,
    Sidebar,
    Topbar,
    RightDrawer,
    CommandPalette,
    ContextMenuComponent,
    DirectoryBrowser,
    ProjectSwitcher,
    ReconnectBanner,
    UpdateBanner,
    MobileTabs,
    NewSessionDialog,
  ],
  templateUrl: './app-shell.html',
  styleUrl: './app-shell.css',
})
export class AppShell {
  readonly shell = inject(ShellStore);

  /**
   * Capacitor (mobile) layout: no sidebar or right drawer; a bottom tab bar
   * takes their place. Fixed for the page lifetime.
   */
  readonly mobile = isCapacitorShell();

  /** The right drawer belongs to the Chat screen only (never on mobile). */
  readonly showDrawer = computed(
    () => !this.mobile && this.shell.isChat() && this.shell.rightDrawerOpen(),
  );

  constructor() {
    inject(DrawerAutoReveal).start();

    const tutorial = inject(TutorialStore);
    afterNextRender(() => {
      setTimeout(() => tutorial.maybeAutoStart(), 600);
    });
  }
}
