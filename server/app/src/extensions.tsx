import type {
  AccountEvent,
  Org,
  OrgAuditEntry,
  OrgMember,
  OrgRole,
  OrgTeam,
  TeamAccess,
} from "@sikemux/protocol";
import type { ComponentType, ReactNode } from "react";

import type { InviteSlots } from "./inviteAccess.ts";
import type { Follow } from "./kit/index.ts";
import type { NavItem } from "./Shell.tsx";

/** What this edition is told about the signed-in person outside an org. */
export type PersonalContext = {
  staff: boolean;
  team: TeamAccess;
  billed: boolean;
};

/** What a top-level page added outside an org is told about where it is. */
export type TopRoutePart = {
  path: string;
  ready: boolean;
  staff: boolean;
  team: TeamAccess;
  follow: Follow;
  go: (to: string, options?: { replace?: boolean }) => void;
};

export type ExtraTopRoute = {
  /** Whether this route handles the given pathname. */
  match: (path: string) => boolean;
  /** Page title shown in the browser tab and loading state. */
  title: string | ((path: string) => string);
  /** Sidebar nav path to mark active when this route is open; defaults to `path`. */
  navPath?: (path: string) => string;
  /** Whether the signed-in person may open this route; defaults to always allowed. */
  when?: (context: PersonalContext) => boolean;
  Body: ComponentType<TopRoutePart>;
};

/** What an added org page or section is told about where it is. */
export type OrgPart = {
  org: Org;
  team: TeamAccess;
  access: OrgAccess;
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

/** Top-level signed-in pages rendered inside the console shell. */
export const extraTopRoutes: ExtraTopRoute[] = [];

/** Extra items appended to the personal sidebar navigation. */
export function personalNavItems(_context: PersonalContext): NavItem[] {
  return [];
}

/** Extra signed-in paths that a sign-in flow may return to. */
export function isExtraReturnPath(_path: string): boolean {
  return false;
}

/** What this edition says about one org's pages. */
export type OrgAccess = {
  /** Whether the person sees a page; `pending` until that is known, `undefined` to leave it to `seesPage`. */
  sees: (page: string) => boolean | "pending" | undefined;
  /** How much on a page waits for the person, said beside its name. */
  count: (page: string) => number | undefined;
  /** What seats come from when the org doesn't buy a Team plan here. */
  plan?: {
    /** Said after the person's role. */
    word: string;
    /** The org page that tells of it. */
    page: string;
  };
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
  /** Drawn in place of the repository approvals and sources on Policies. */
  policyRepos?: Slot;
} & InviteSlots = {
  policyTop: [],
  policyEnd: [],
};

export function Slots({
  at,
  ...part
}: SlotPart & { at: "policyTop" | "policyEnd" }) {
  return slots[at].map((Part, index) => <Part key={index} {...part} />);
}

/** A tab beside a core page's own, one step further down its address. */
export type ExtraTab = {
  path: string;
  name: string;
  /** `null` while it is being counted. */
  count?: number | null;
  body: ReactNode;
};

const NO_TABS: ExtraTab[] = [];

export function useSettingsTabs(_part: SlotPart): ExtraTab[] {
  return NO_TABS;
}

/** The group is unset while it loads. */
export function useGroupTabs(_part: SlotPart, _group?: OrgTeam): ExtraTab[] {
  return NO_TABS;
}

/** The member is unset while they load. */
export function useMemberTabs(
  _part: SlotPart,
  _member?: OrgMember,
): ExtraTab[] {
  return NO_TABS;
}

/** What this edition knows about groups that the core doesn't, by the group's id. */
export type GroupNotes = {
  badge?: (group: string) => ReactNode;
  /** Said over the group's page. */
  notice?: (group: string) => ReactNode;
  /** Why nobody can be added to a group or taken out of it here, when they can't. */
  locked?: (group: string) => string | undefined;
  /** How someone came to be in a group. */
  source?: (group: string, member: string) => string;
  /** What else deleting it does. */
  deleting?: (group: string) => ReactNode;
};

const NO_NOTES: GroupNotes = {};

export function useGroupNotes(_part: SlotPart): GroupNotes {
  return NO_NOTES;
}

export type AuditPart = string | { b: string };

/** An entry of the audit log in this edition's words, read after the name of who did it. */
export type AuditWords = {
  words: AuditPart[];
  icon?: ReactNode;
  badge?: ReactNode;
};

const CORE_WORDS = (_entry: OrgAuditEntry): AuditWords | undefined => undefined;

/** Words an entry, or leaves it to the core. */
export function useAuditWords(_org: Org): typeof CORE_WORDS {
  return CORE_WORDS;
}
