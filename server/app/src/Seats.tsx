import type { Org, OrgMember } from "@sikemux/protocol";

import { Avatar, PersonAvatar } from "./Avatar.tsx";
import type { OrgAccess } from "./extensions.tsx";
import type { Follow } from "./kit/index.ts";
import { orgPath } from "./navigation.ts";
import { frozen } from "./orgs.ts";

export function MemberAvatar({
  member,
  size,
}: {
  member: OrgMember;
  size?: number;
}) {
  if (member.you) return <Avatar size={size} />;
  return (
    <PersonAvatar
      seed={member.avatarSeed}
      imageUrl={member.imageUrl}
      size={size}
    />
  );
}

export const nameOf = (member: OrgMember) => member.name ?? "Someone";

export const freeSeats = ({ seats }: Org) =>
  Math.max(0, seats.limit - seats.held);

/** How many of the org's seats are taken, by its `members` and open invites, leading an owner to where more come from. */
export function SeatCount({
  org,
  members,
  access,
  follow,
}: {
  org: Org;
  members?: number;
  access: OrgAccess;
  follow: Follow;
}) {
  const { held, limit } = org.seats;
  const invited = members === undefined ? 0 : held - members;
  const billing = orgPath(org.id, access.plan?.page ?? "billing");
  if (frozen(org))
    return (
      <span className="seats">
        {held} {held === 1 ? "seat" : "seats"} held
      </span>
    );
  const inside = (
    <>
      <span className={held >= limit ? "meter full" : "meter"} aria-hidden>
        <b style={{ width: `${Math.min(100, (held / limit) * 100)}%` }} />
      </span>
      {held} of {limit} seats{invited > 0 ? ` · ${invited} invited` : null}
    </>
  );
  return org.role === "owner" ? (
    <a className="seats" href={billing} onClick={follow(billing)}>
      {inside}
    </a>
  ) : (
    <span className="seats">{inside}</span>
  );
}
