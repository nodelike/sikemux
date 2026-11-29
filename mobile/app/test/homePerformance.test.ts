import { describe, expect, it, vi } from 'vitest';

import { forgetCache, primeCache, subscribeCache } from '@/core/swr';
import { pageHtmlKey, recordPageUpdate, type ListedPage } from '@/pages/api';
import { readAppSource } from './composerSources.mjs';

describe('Home tab & host switching performance contracts', () => {
  it('never hides Home tabs or host panes with display: none (which collapses FlashList and triggers full Fabric relayout)', () => {
    for (const file of ['src/devices/HomeScreen.tsx', 'src/devices/UnifiedHome.tsx', 'src/devices/HostContent.tsx']) {
      const source = readAppSource(file);
      expect(source, `${file} must not use display: 'none'`).not.toMatch(/display\s*:\s*['"]none['"]/);
      expect(source, `${file} must stack kept panes via StackedPane`).toContain('StackedPane');
    }
  });

  it('keeps StackedPane free of context providers so flipping active panes never fans out re-renders', () => {
    const source = readAppSource('src/ui/StackedPane.tsx');
    expect(source).not.toContain('Provider');
    expect(source).toContain("pointerEvents={active ? 'auto' : 'none'}");
  });

  it('isolates UnifiedHome tab panes behind memo + useLatestWhileActive so tab flips do not re-render FlashList', () => {
    const source = readAppSource('src/devices/UnifiedHome.tsx');
    expect(source).toContain('useLatestWhileActive');
    expect(source).toContain('const UnifiedAgentsPane = memo(');
    expect(source).toContain('const UnifiedArtifactsPane = memo(');
  });
});

describe('Artifact viewer freeze & back-navigation regressions', () => {
  it('subscribes ArtifactScreen to a narrow host slice and memoizes ArtifactWebView source so host ticks never reload WebView', () => {
    const screen = readAppSource('src/app/device/[core]/page/[id].tsx');
    expect(screen).toContain('useHostSlice(');
    expect(screen).not.toMatch(/\buseLive\s*\(/);

    const webView = readAppSource('src/pages/ArtifactWebView.tsx');
    expect(webView).toContain('memo(function ArtifactWebView');
    expect(webView).toContain('useMemo(() => ({ html');
    expect(webView).not.toContain('source={{ html');
  });

  it('does not notify or rewrite cached artifact HTML when recordPageUpdate sees an unchanged page object', () => {
    const core = 'test-core';
    const page = {
      id: 'page-1',
      title: 'Icon Concepts',
      shownAt: Date.now(),
      life: 'kept',
      versions: 2,
    } as unknown as ListedPage;
    const htmlKey = pageHtmlKey(core, page.id);
    forgetCache('pageHtml:test-core');
    primeCache(htmlKey, { html: '<html>big</html>', versions: 2, page });

    const listener = vi.fn();
    const unsub = subscribeCache(htmlKey, listener);
    try {
      recordPageUpdate(core, page);
      expect(listener).not.toHaveBeenCalled();
    } finally {
      unsub();
      forgetCache('pageHtml:test-core');
    }
  });

  it('skips synchronous JSON.stringify on oversized artifact HTML before scheduling disk persistence', () => {
    vi.useFakeTimers();
    const stringifySpy = vi.spyOn(JSON, 'stringify');
    const hugeHtml = 'x'.repeat(2_000_000);
    const key = 'pageHtml:oversized\0p1';
    try {
      primeCache(key, { html: hugeHtml, versions: 1 }, { diskKey: 'page-html:oversized:p1', maxBytes: 1_000_000 });
      vi.runAllTimers();
      expect(stringifySpy).not.toHaveBeenCalled();
    } finally {
      stringifySpy.mockRestore();
      forgetCache('pageHtml:oversized');
      vi.useRealTimers();
    }
  });
});
