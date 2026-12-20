import { Routes } from '@angular/router';

import { StartView } from '../views/start/start';
import { ChatView } from '../views/chat/chat';
import { SettingsView } from '../views/settings/settings';
import { TerminalView } from '../views/terminal/terminal';
import { ExplorerView } from '../views/explorer/explorer';
import { DebugView } from '../views/debug/debug';
import { StatsView } from '../views/stats/stats';
import { SchedulesView } from '../views/schedules/schedules';
import { BrowserView } from '../views/browser-view/browser-view';
import { BrowserToolbarView } from '../views/browser-toolbar/browser-toolbar';
import { AboutView } from '../views/about/about';
import { UpdatesView } from '../views/updates/updates';
import { JoinShareView } from '../views/join-share/join-share';
import { desktopOnlyGuard } from '../core/mobile-guard';

/** Flat routes rendered inside `AppShell` (WP-SHELL / F1-11). Each route */
export const routes: Routes = [
  { path: '', component: StartView, data: { screen: 'start' } },
  { path: 'connect', redirectTo: '', pathMatch: 'full' },
  { path: 'chat/:sessionID', component: ChatView, data: { screen: 'chat' } },
  { path: 'settings', component: SettingsView, data: { screen: 'settings' } },
  // Desktop-only screens: redirected to Start in the Capacitor shell (mobile-guard).
  { path: 'terminal', component: TerminalView, data: { screen: 'terminal' }, canActivate: [desktopOnlyGuard] },
  { path: 'explorer', component: ExplorerView, data: { screen: 'explorer' }, canActivate: [desktopOnlyGuard] },
  { path: 'debug', component: DebugView, data: { screen: 'debug' }, canActivate: [desktopOnlyGuard] },
  { path: 'stats', component: StatsView, data: { screen: 'stats' }, canActivate: [desktopOnlyGuard] },
  { path: 'schedules', component: SchedulesView, data: { screen: 'schedules' }, canActivate: [desktopOnlyGuard] },
  // F8-4: static, localized "What is Bebok?" explainer page.
  { path: 'about', component: AboutView, data: { screen: 'about' } },
  { path: 'updates', component: UpdatesView, data: { screen: 'updates' } },
  { path: 'join', component: JoinShareView, data: { screen: 'join' } },
  {
    path: 'browser-view',
    component: BrowserView,
    data: { screen: 'browserView', bare: true },
    canActivate: [desktopOnlyGuard],
  },
  {
    // Toolbar of the desktop browser window (`browser-window-*`); not used in the browser shell.
    path: 'browser-toolbar',
    component: BrowserToolbarView,
    data: { screen: 'browserView', bare: true },
    canActivate: [desktopOnlyGuard],
  },
  { path: 'config', redirectTo: 'settings', pathMatch: 'full' },
  { path: '**', redirectTo: '' },
];
