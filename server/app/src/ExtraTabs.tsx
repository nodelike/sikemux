import type { ReactNode } from "react";

import type { ExtraTab } from "./extensions.tsx";
import { Tabs, type Follow } from "./kit/index.ts";

/** A core page's own tab with an edition's beside it, and the added tab's body while it is the one open. */
export function withTabs({
  label,
  home,
  extra,
  at,
  follow,
}: {
  label: string;
  home: { to: string; name: string; count?: number | null };
  extra: ExtraTab[];
  /** The part of the address that names a tab. */
  at?: string;
  follow: Follow;
}): { tabs?: ReactNode; body?: ReactNode } {
  if (!extra.length) return {};
  const open = extra.find(({ path }) => path === at);
  const toOf = (path: string) => `${home.to}/${path}`;
  return {
    tabs: (
      <Tabs
        label={label}
        current={open ? toOf(open.path) : home.to}
        follow={follow}
        tabs={[
          home,
          ...extra.map(({ path, name, count }) => ({
            to: toOf(path),
            name,
            count,
          })),
        ]}
      />
    ),
    body: open?.body,
  };
}
