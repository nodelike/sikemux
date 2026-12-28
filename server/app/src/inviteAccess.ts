import type {
  OrgInvite,
  OrgInviteCreate,
  OrgRole,
  OrgTeam,
} from "@sikemux/protocol";
import type { ComponentType } from "react";

import { slots, type GroupNotes, type SlotPart } from "./extensions.tsx";

/** What an invite gives besides a role in the org. */
export type InviteAccess = Pick<OrgInviteCreate, "teamIds" | "projectGrants">;

/** What an edition's part of the invite dialog is told. */
export type InviteAccessPart = SlotPart & {
  /** Unset while loading. */
  groups?: OrgTeam[];
  notes: GroupNotes;
  /** The org role the invite gives, as chosen so far. */
  role: OrgRole;
  value: InviteAccess;
  disabled: boolean;
  onChange: (value: InviteAccess) => void;
};

/** What an edition is told to say what an invite gives. */
export type InviteOpensPart = SlotPart & {
  /** Unset while loading. */
  groups?: OrgTeam[];
  invite: OrgInvite;
  /** `row` is a cell of the invites table, `made` a sentence once the invite is made. */
  at: "row" | "made";
};

export type InviteSlots = {
  /** Where someone picks what the invite gives. With it, the org role shrinks to a menu below. */
  inviteAccess?: ComponentType<InviteAccessPart>;
  /** What an open invite gives, in its row and once it is made. */
  inviteOpens?: ComponentType<InviteOpensPart>;
};

/** An edition's own `slots` may leave these out of its type altogether. */
export function inviteSlots(): InviteSlots {
  const all: InviteSlots & Pick<typeof slots, "policyTop"> = slots;
  return all;
}

/** Only what was picked, so an invite that gives nothing more is sent as it always was. */
export const picked = ({
  teamIds,
  projectGrants,
}: InviteAccess): InviteAccess => ({
  ...(teamIds?.length ? { teamIds } : {}),
  ...(projectGrants?.length ? { projectGrants } : {}),
});
