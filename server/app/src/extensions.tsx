import type { Org, OrgRole, TeamAccess } from "@sikemux/protocol";
import type { ComponentType, ReactNode } from "react";

import type { Follow } from "./kit/index.ts";

/** What an added org page or section is told about where it is. */
export type OrgPart = {
  org: Org;
  team: TeamAccess;
  /** The parts of the address under the page. */
  under: string[];
  follow: Follow;
  go: (to: string, options?: { replace?: boolean }) => void;
};

export type ExtraPage = {
  page: string;
  name: string;
  /** What a phone's tab bar calls it. */
  short: string;
  icon: ReactNode;
  /** The built-in page it comes before in the sidebar. */
  before: string;
  Body: ComponentType<OrgPart>;
};

/**
 * What another edition of the console adds to this one. The commercial build puts its own
 * file in place of this one, so everything it needs from the core pages is named here.
 */

/** Org pages, each at `/orgs/:id/:page`. */
export const extraPages: ExtraPage[] = [];

/** Whether someone sees an org page. `undefined` leaves it to `seesPage`. */
export function seesExtraPage(_org: Org, _page: string): boolean | undefined {
  return undefined;
}

/** The roles this edition gives people, most able first, and what each is for. */
export const roles: { role: OrgRole; detail: string }[] = [
  { role: "owner", detail: "Everything, with billing" },
  { role: "admin", detail: "People, domains and policies" },
  { role: "user", detail: "Works in the org" },
];

type Slot = ComponentType<OrgPart>;

/** Sections inside a core page, drawn in order. */
export const slots: {
  policyTop: Slot[];
  policyEnd: Slot[];
  settingsEnd: Slot[];
} = {
  policyTop: [],
  policyEnd: [],
  settingsEnd: [],
};

export function Slots({ at, ...part }: OrgPart & { at: keyof typeof slots }) {
  return slots[at].map((Part, index) => <Part key={index} {...part} />);
}
