import type { Palette } from "@shared/wire.generated";
import { useLayoutEffect, useSyncExternalStore } from "react";

import { DEFAULT_PALETTE, wearPicked } from "../chat/themes/bus.ts";

/** The light side of the account pages' colours, for what is drawn with the Mac's styles. */
const LIGHT_PALETTE: Palette = {
  ...DEFAULT_PALETTE,
  theme: {
    ...DEFAULT_PALETTE.theme,
    id: "share-light",
    name: "Light",
    dark: false,
    chrome: {
      bg: "#ffffff",
      bgDim: "#f7f7f8",
      bgRaised: "#ffffff",
      ink: "#18181b",
      inkDim: "#696971",
      inkMuted: "#8f8f97",
      acc: "#7450c7",
      accLine: "rgba(116,80,199,0.28)",
      accDim: "rgba(116,80,199,0.09)",
      line: "#e6e6e8",
      hl: "rgba(116,80,199,0.05)",
      danger: "#c33149",
    },
    editor: {
      fg: "#2d2737",
      bg: "transparent",
      caret: "#7450c7",
      selection: "#d9cff0",
      activeLine: "rgba(116,80,199,0.06)",
      gutter: "#877e91",
      gutterActive: "#7450c7",
      indent: "#ded7e6",
      indentActive: "#bcb0cc",
    },
    highlight: {
      keyword: "#7048bd",
      string: "#087f63",
      comment: "#81788d",
      number: "#9a5b00",
      function: "#a72b72",
      type: "#875200",
      variable: "#2d2737",
      property: "#176d99",
      tag: "#a72b72",
      operator: "#625b70",
      link: "#087f63",
      invalid: "#c33149",
      meta: "#625b70",
      heading: "#7048bd",
    },
  },
  tokens: {
    ...DEFAULT_PALETTE.tokens,
    tertiary: "#696971",
    inkFaint: "#696971",
    accent: "#7450c7",
    onAccent: "#ffffff",
    live: "#0f9d74",
    warn: "#a8650a",
    danger: "#c33149",
    cmd: "#a72b72",
    gitAdded: "#087f63",
    gitModified: "#9a5b00",
    gitUntracked: "#087f63",
    gitDeleted: "#c33149",
    gitRenamed: "#176d99",
  },
};

function subscribe(changed: () => void) {
  const observer = new MutationObserver(changed);
  observer.observe(document.documentElement, {
    attributeFilter: ["data-theme"],
  });
  return () => observer.disconnect();
}

const isLight = () => document.documentElement.dataset.theme === "light";

/** Whether this page is in light, which `public/appearance.js` settles for every page. */
export function useLight(): boolean {
  return useSyncExternalStore(subscribe, isLight);
}

/** Dresses a shared page in the look this browser chose, dark or light. */
export function useShareLook(): void {
  const light = useLight();
  useLayoutEffect(() => {
    wearPicked(light ? LIGHT_PALETTE : DEFAULT_PALETTE);
    document.documentElement.style.colorScheme = light ? "light" : "dark";
  }, [light]);
}
