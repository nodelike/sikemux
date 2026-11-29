import { formatAge, formatTimeLeft } from '@shared/lib/format';
import { basename } from '@shared/lib/paths';
import type { Snapshot } from '@/core/protocol';
import type { Translate } from '@/i18n';
import type { ListedPage } from './api';

export function timeLeftShort(until: number, now: number, t: Translate): string {
  const leftMs = Math.max(0, until - now);
  const minute = 60_000;
  const hour = 60 * minute;
  const day = 24 * hour;
  if (leftMs < minute) return t('<1m');
  if (leftMs < hour) return t('{count}m', { count: Math.ceil(leftMs / minute) });
  if (leftMs < day) return t('{count}h', { count: Math.max(1, Math.round(leftMs / hour)) });
  return t('{count}d', { count: Math.max(1, Math.round(leftMs / day)) });
}

export function expiryShort(page: ListedPage, now: number, t: Translate): string | undefined {
  if (page.life === 'goes' && page.at !== undefined) return timeLeftShort(page.at, now, t);
  if (page.life === 'withCall') return t('with ask');
  return undefined;
}

export function keepLabel(page: ListedPage, now: number, t: Translate): string {
  if (page.shared) return t('Shared · stop sharing before letting go');
  if (page.life === 'kept') return t('Kept · tap to let go');
  if (page.life === 'withCall') return t('Keep · goes a day after you answer');
  if (page.at !== undefined) return t('Keep · goes in {left}', { left: formatTimeLeft(page.at, now, t) });
  return t('Keep artifact');
}

export function lifeSummary(page: ListedPage, now: number, t: Translate): string {
  if (page.shared) return t('Ends in {left}', { left: formatTimeLeft(page.shared.expiresAt, now, t) });
  if (page.life === 'kept') return formatAge(page.shownAt, now, t);
  if (page.life === 'withCall') return t('With its ask');
  if (page.at !== undefined) return t('{left} left', { left: timeLeftShort(page.at, now, t) });
  return formatAge(page.shownAt, now, t);
}

export function projectNameOf(snapshot: Snapshot | undefined, project: string | undefined): string | undefined {
  if (!project) return undefined;
  const matched = snapshot?.workspace.projects.find((known) => known.path === project || known.id === project);
  return matched?.name ?? (basename(project) || project);
}
