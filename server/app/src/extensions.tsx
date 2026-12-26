import type { AccountEvent, Org, OrgRole, TeamAccess } from "@sikemux/protocol";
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

/** What a section added to a core page is told as well. */
export type SlotPart = OrgPart & {
  /** Whether the person may change what the page holds. */
  editable: boolean;
};

export type ExtraPage = {
  page: string;
  name: string;
  /** What a phone's tab bar calls it. */
  short: string;
  icon: ReactNode;
  /** The built-in page it comes before in the sidebar; last when left out. */
  before?: string;
  Body: ComponentType<OrgPart>;
};

/**
 * What another edition of the console adds to this one. The commercial build puts its own
 * file in place of this one, so everything it needs from the core pages is named here.
 */

/** Org pages, each at `/orgs/:id/:page`. */
export const extraPages: ExtraPage[] = [];

/** What this edition says about one org's pages. */
export type OrgAccess = {
  /** Whether the person sees a page; `pending` until that is known, `undefined` to leave it to `seesPage`. */
  sees: (page: string) => boolean | "pending" | undefined;
  /** How much on a page waits for the person, said beside its name. */
  count: (page: string) => number | undefined;
};

const PLAIN: OrgAccess = { sees: () => undefined, count: () => undefined };

/** Read once around the console, so an edition can ask its API and draw again. */
export function useOrgAccess(_org: Org | undefined): OrgAccess {
  return PLAIN;
}

/** Hears what the API sent, or nothing after a gap that may have hidden some. */
export function heard(_events?: readonly AccountEvent[]): void {}

/** The roles this edition gives people, most able first, and what each is for. */
export const roles: { role: OrgRole; detail: string }[] = [
  { role: "owner", detail: "Everything, with billing" },
  { role: "admin", detail: "People, domains and policies" },
  { role: "user", detail: "Works in the org" },
];

type Slot = ComponentType<SlotPart>;

/** Sections inside a core page, drawn in order. */
export const slots: {
  policyTop: Slot[];
  policyEnd: Slot[];
  settingsEnd: Slot[];
  /** Drawn in place of the repository approvals and sources on Policies. */
  policyRepos?: Slot;
} = {
  policyTop: [],
  policyEnd: [],
  settingsEnd: [],
};

export function Slots({
  at,
  ...part
}: SlotPart & { at: "policyTop" | "policyEnd" | "settingsEnd" }) {
  return slots[at].map((Part, index) => <Part key={index} {...part} />);
}
