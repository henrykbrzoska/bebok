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
import { AboutView } from '../views/about/about';
import { UpdatesView } from '../views/updates/updates';
import { JoinShareView } from '../views/join-share/join-share';

/** Flat routes rendered inside `AppShell` (WP-SHELL / F1-11). Each route */
export const routes: Routes = [
  { path: '', component: StartView, data: { screen: 'start' } },
  { path: 'connect', redirectTo: '', pathMatch: 'full' },
  { path: 'chat/:sessionID', component: ChatView, data: { screen: 'chat' } },
  { path: 'settings', component: SettingsView, data: { screen: 'settings' } },
  { path: 'terminal', component: TerminalView, data: { screen: 'terminal' } },
  { path: 'explorer', component: ExplorerView, data: { screen: 'explorer' } },
  { path: 'debug', component: DebugView, data: { screen: 'debug' } },
  { path: 'stats', component: StatsView, data: { screen: 'stats' } },
  { path: 'schedules', component: SchedulesView, data: { screen: 'schedules' } },
  { path: 'about', component: AboutView, data: { screen: 'about' } },
  { path: 'updates', component: UpdatesView, data: { screen: 'updates' } },
  { path: 'join', component: JoinShareView, data: { screen: 'join' } },
  {
    path: 'browser-view',
    component: BrowserView,
    data: { screen: 'browserView', bare: true },
  },
  { path: 'config', redirectTo: 'settings', pathMatch: 'full' },
  { path: '**', redirectTo: '' },
];
