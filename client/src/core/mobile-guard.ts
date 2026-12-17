import { inject } from '@angular/core';
import { CanActivateFn, Router } from '@angular/router';

import { isCapacitorShell } from './transport.strategy';

/**
 * Desktop-only screens (explorer, terminal/PTY, debug, stats, schedules,
 * browser viewer) are not reachable in the Capacitor shell: the phone keeps
 * the compact chat surface. Outside Capacitor the guard is a no-op.
 */
export const desktopOnlyGuard: CanActivateFn = () =>
  isCapacitorShell() ? inject(Router).createUrlTree(['/']) : true;
