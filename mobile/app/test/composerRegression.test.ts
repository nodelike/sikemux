import { describe, expect, it } from 'vitest';

import { modelChipPlan } from '@/chat/modelChipPlan';
import { locateTokens, pillFitsMark } from '@/chat/pillLayout';
import { INVISIBLE_TEXT } from '@/ui/theme';
import { readAppSource } from './composerSources.mjs';

/** Encodes a CSS rgba(...) or #rrggbbaa color the way Android Fabric's `hostPlatformColorFromRGBA` does. */
function fabricAndroidArgb(color: string): number {
  const rgba = /^rgba\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*,\s*([\d.]+)\s*\)$/.exec(color.trim());
  if (rgba) {
    const [, r, g, b, a] = rgba;
    const alpha = Math.round(Number(a) * 255) & 0xff;
    return ((alpha << 24) | ((Number(r) & 0xff) << 16) | ((Number(g) & 0xff) << 8) | (Number(b) & 0xff)) >>> 0;
  }
  const hex = /^#([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})$/i.exec(color.trim());
  if (hex) {
    const [, r, g, b, a] = hex;
    return ((parseInt(a, 16) << 24) | (parseInt(r, 16) << 16) | (parseInt(g, 16) << 8) | parseInt(b, 16)) >>> 0;
  }
  if (color.trim() === 'transparent') return 0;
  throw new Error(`Unsupported color in test: ${color}`);
}

describe('Android composer text and pill rendering regressions', () => {
  it('encodes INVISIBLE_TEXT as zero-alpha non-zero ARGB so Android Fabric never treats it as UndefinedColor (0)', () => {
    const argb = fabricAndroidArgb(INVISIBLE_TEXT);
    expect(argb >>> 24).toBe(0);
    expect(argb).not.toBe(0);
  });

  it('never uses color: transparent in ComposerInput or secret text inputs where Android Fabric falls back to black/inherited ink', () => {
    const files = ['src/chat/ComposerInput.tsx', 'src/chat/Question.tsx', 'src/app/device/[core]/call/[id].tsx'];
    for (const rel of files) {
      const source = readAppSource(rel);
      expect(source, `${rel} must use INVISIBLE_TEXT instead of color: 'transparent'`).not.toMatch(
        /(?<![A-Za-z])color\s*:\s*['"](?:transparent|rgba\(\s*0\s*,\s*0\s*,\s*0\s*,\s*0\s*\))['"]/,
      );
    }
  });

  it('keeps [Image #1] and @agent pills aligned without stale-line collisions or clipped agent names', () => {
    const text = '[Image #1] ask @Chief\n';
    const tokens = [
      { start: 0, end: 10, id: 'image:att-1', label: 'Image 1' },
      { start: 15, end: 21, id: 'agent:chief' },
    ];
    const lines = [
      { text: '[Image #1] ask @Chief\n', x: 0, y: 0, width: 150, height: 20 },
      { text: '\u200B', x: 0, y: 20, width: 0, height: 20 },
    ];
    expect(locateTokens(text, tokens, lines)).toEqual([
      { token: tokens[0], line: lines[0], prefix: '', raw: '[Image #1]' },
      { token: tokens[1], line: lines[0], prefix: '[Image #1] ask ', raw: '@Chief' },
    ]);

    // Stale lines from before a prefix edit must not place pills over shifted characters.
    const edited = 'hey [Image #1] ask @Chief\n';
    const shiftedTokens = tokens.map((token) => ({ ...token, start: token.start + 4, end: token.end + 4 }));
    expect(locateTokens(edited, shiftedTokens, lines)).toEqual([]);

    // [Image #1] saves 3 chars over raw text so thumbnail + "Image 1" fits; short @agent names drop the mark instead of clipping.
    expect(pillFitsMark('[Image #1]', 'Image 1', 70, true)).toBe(true);
    expect(pillFitsMark('@Chief', '@Chief', 48, false)).toBe(false);
    expect(pillFitsMark('@Ginkotsu', '@Ginkotsu', 69, false)).toBe(false);
    expect(pillFitsMark('+src/chat/ComposerInput.tsx', 'src/chat/ComposerInput.tsx', 186, false)).toBe(true);
  });

  it('drops ModelChip effort word and gauge progressively so chevron never collides with ContextRing on narrow Android widths', () => {
    // 412dp phone with YOLO + Stash + Add + ContextRing + Send (~168dp model slot): drops effort word, keeps model + gauge + chevron.
    expect(modelChipPlan(168, 'Gemini 4 Neon', 'High')).toEqual({
      showModel: true,
      showGauge: true,
      showEffortWord: false,
      showChevron: true,
    });
    // 360dp phone (~117dp model slot): drops gauge too so model name truncates cleanly without spilling onto ContextRing.
    expect(modelChipPlan(117, 'Gemini 4 Neon', 'High')).toEqual({
      showModel: true,
      showGauge: false,
      showEffortWord: false,
      showChevron: true,
    });
    // Tight slot (e.g. summarising token count in ContextRing + badge on Stash): shows icon + chevron only.
    expect(modelChipPlan(62, 'Gemini 4 Neon', 'High')).toEqual({
      showModel: false,
      showGauge: false,
      showEffortWord: false,
      showChevron: true,
    });
    // Wide slot (~220dp): full model + gauge + effort word + chevron.
    expect(modelChipPlan(220, 'Gemini 4 Neon', 'High')).toEqual({
      showModel: true,
      showGauge: true,
      showEffortWord: true,
      showChevron: true,
    });
  });
});
