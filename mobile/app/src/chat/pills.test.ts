import { describe, expect, it } from 'vitest';

import { chipWords, locateTokens, tokenIcon } from './pillLayout';

describe('pill helpers', () => {
  it('formats sent and draft chip labels like desktop', () => {
    expect(chipWords('image', 'Image #1')).toEqual({ key: 'Image 1' });
    expect(chipWords('image:abc', 'Image #2')).toEqual({ key: 'Image 2' });
    expect(chipWords('agent', '@Ginkotsu')).toEqual({ key: '@Ginkotsu' });
    expect(chipWords('file', '+src/main.rs')).toEqual({ key: 'src/main.rs' });
    expect(chipWords('command', '/review')).toEqual({ key: 'review' });
    expect(chipWords('skill', '$deploy')).toEqual({ key: 'deploy' });
    expect(chipWords('issue', '#42 fix(mobile): broken pills')).toEqual({ key: '#42', title: 'broken pills' });
    expect(tokenIcon('image:1')).toBe('IconImage');
    expect(tokenIcon('agent:chief')).toBe('IconAgent');
    expect(tokenIcon('tracked:pull:9:https://example.com')).toBe('IconPullRequest');
  });

  it('locates single-line composer tokens across wrapped lines and skips wrapped tokens', () => {
    const text = '[Image #1] check with @Ginkotsu\nand @Uotani too';
    const lines = [
      { text: '[Image #1] check with ', x: 0, y: 0, width: 150, height: 18 },
      { text: '@Ginkotsu\n', x: 0, y: 18, width: 70, height: 18 },
      { text: 'and @Uotani too', x: 0, y: 36, width: 120, height: 18 },
    ];
    const tokens = [
      { start: 0, end: 10, id: 'image:1', label: 'Image 1' },
      { start: 22, end: 31, id: 'agent:ginkotsu' },
      { start: 36, end: 43, id: 'agent:uotani' },
    ];
    expect(locateTokens(text, tokens, lines)).toEqual([
      { token: tokens[0], line: lines[0], prefix: '', raw: '[Image #1]' },
      { token: tokens[1], line: lines[1], prefix: '', raw: '@Ginkotsu' },
      { token: tokens[2], line: lines[2], prefix: 'and ', raw: '@Uotani' },
    ]);

    const splitLines = [
      { text: 'see [Image ', x: 0, y: 0, width: 80, height: 18 },
      { text: '#1] now', x: 0, y: 18, width: 60, height: 18 },
    ];
    expect(locateTokens('see [Image #1] now', [{ start: 4, end: 14, id: 'image:1', label: 'Image 1' }], splitLines)).toEqual([]);
  });
});
