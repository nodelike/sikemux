import type { Org, OrgMember } from "@sikemux/protocol";

import { PersonAvatar } from "./Avatar.tsx";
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

/** How many of the org's seats are taken, leading an owner to the bill. */
export function SeatCount({ org, follow }: { org: Org; follow: Follow }) {
  const { held, limit } = org.seats;
  const billing = orgPath(org.id, "billing");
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
      {held} of {limit} seats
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
