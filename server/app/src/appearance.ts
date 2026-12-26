import { useSyncExternalStore } from "react";

export type Appearance = "dark" | "light" | "system";

/** `public/appearance.js` reads the same key before the first paint. */
const KEY = "sikemux.appearance";
const CHANGED = "sikemux:appearance";

function read(): Appearance {
  try {
    const kept = localStorage.getItem(KEY);
    if (kept === "dark" || kept === "light") return kept;
  } catch {
    /* Storage is off, so this browser keeps following the system. */
  }
  return "system";
}

function subscribe(changed: () => void) {
  addEventListener(CHANGED, changed);
  addEventListener("storage", changed);
  return () => {
    removeEventListener(CHANGED, changed);
    removeEventListener("storage", changed);
  };
}

/** How Sikemux looks in this browser. */
export function useAppearance(): [Appearance, (next: Appearance) => void] {
  const chosen = useSyncExternalStore(subscribe, read);
  const choose = (next: Appearance) => {
    try {
      if (next === "system") localStorage.removeItem(KEY);
      else localStorage.setItem(KEY, next);
    } catch {
      return;
    }
    dispatchEvent(new Event(CHANGED));
  };
  return [chosen, choose];
}
