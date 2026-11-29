import type { SentChipKind } from '@shared/wire.generated';
import type { IconName } from '@/ui/icons.generated';
import { IMAGE } from './imageTags';
import { AGENT, EARLIER, FILE, FOLDER, SKILL, TRACKED, type DraftToken } from './mentions';

export type MeasuredLine = {
  text: string;
  x: number;
  y: number;
  width: number;
  height: number;
};

export type LocatedToken = {
  token: DraftToken;
  line: Pick<MeasuredLine, 'x' | 'y' | 'width' | 'height'>;
  prefix: string;
  raw: string;
};

/** What a chip says: its handle without the sign typed to make it, and for an issue or pull request its title after the number. */
export function chipWords(kind: SentChipKind | string, label: string): { key: string; title?: string } {
  if (kind === 'image' || kind.startsWith(IMAGE)) {
    return { key: label.replace('#', '') };
  }
  if (kind === 'issue' || kind === 'pull' || kind.startsWith(TRACKED)) {
    const space = label.indexOf(' ');
    if (space > 0) {
      const key = label.slice(0, space);
      const rawTitle = label.slice(space + 1);
      const colon = rawTitle.indexOf(': ');
      const title = colon > 0 && colon <= 24 && !rawTitle.slice(0, colon).includes(' ') ? rawTitle.slice(colon + 2) : rawTitle;
      return { key, title: title || undefined };
    }
  }
  if (kind === 'agent' || kind.startsWith(AGENT)) {
    return { key: label };
  }
  const bare = /^[@+/$]/.test(label) ? label.slice(1) : label;
  return { key: bare };
}

export function tokenIcon(id: string): IconName {
  if (id.startsWith(IMAGE)) return 'IconImage';
  if (id.startsWith(AGENT)) return 'IconAgent';
  if (id.startsWith('command:')) return 'IconBolt';
  if (id.startsWith(SKILL)) return 'IconBook';
  if (id.startsWith('sikemux://reply/')) return 'IconReply';
  if (id.startsWith(EARLIER)) return 'IconMessage';
  if (id.startsWith(TRACKED)) return id.slice(TRACKED.length).startsWith('pull') ? 'IconPullRequest' : 'IconIssue';
  if (id.startsWith(FOLDER)) return 'IconFolder';
  if (id.startsWith(FILE)) return 'IconFile';
  return 'IconFile';
}

/** Whether a token pill of `pillWidth` has room for its leading mark alongside the unclipped `key` label. */
export function pillFitsMark(raw: string, key: string, pillWidth: number, isImage: boolean): boolean {
  if (isImage) return pillWidth >= 54;
  if (!raw.length || !key.length) return false;
  const rawWidth = Math.max(0, pillWidth - 2);
  const keyEst = rawWidth * (key.length / raw.length) * 0.84;
  return pillWidth >= keyEst + 21;
}

/** Maps each single-line token in `text` to its visual line and the prefix before it on that line. */
export function locateTokens(text: string, tokens: readonly DraftToken[], lines: readonly MeasuredLine[]): LocatedToken[] {
  if (!tokens.length || !lines.length) return [];
  const lineRanges: { start: number; end: number; line: Pick<MeasuredLine, 'x' | 'y' | 'width' | 'height'> }[] = [];
  let cursor = 0;
  for (const line of lines) {
    while (cursor < text.length && text[cursor] === '\n' && !line.text.startsWith('\n')) cursor += 1;
    const rawLine = line.text.endsWith('\u200B') ? line.text.slice(0, -1) : line.text;
    if (!rawLine) {
      if (cursor >= text.length) continue;
      return [];
    }
    const stripped = rawLine.endsWith('\n') ? rawLine.slice(0, -1) : rawLine;
    let start = cursor;
    let matchedLen = stripped.length;
    if (text.startsWith(rawLine, cursor)) {
      matchedLen = rawLine.length;
    } else if (text.startsWith(stripped, cursor)) {
      matchedLen = stripped.length;
    } else if (text[cursor] === ' ' && text.startsWith(stripped, cursor + 1)) {
      start = cursor + 1;
      matchedLen = stripped.length;
    } else {
      return [];
    }
    const end = Math.min(text.length, start + matchedLen);
    lineRanges.push({ start, end, line });
    cursor = end;
  }

  const located: LocatedToken[] = [];
  for (const token of tokens) {
    const found = lineRanges.find((range) => token.start >= range.start && token.end <= range.end);
    if (!found) continue;
    located.push({
      token,
      line: found.line,
      prefix: text.slice(found.start, token.start),
      raw: text.slice(token.start, token.end),
    });
  }
  return located;
}
