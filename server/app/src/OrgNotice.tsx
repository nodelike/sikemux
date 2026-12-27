import type { Org, TeamAccess } from "@sikemux/protocol";
import { IconHourglass, IconPause } from "@shared/ui/Icons";

import { btnClass, Notice, type Follow } from "./kit/index.ts";
import { orgPath } from "./navigation.ts";
import { changeable, frozen, renewable } from "./orgs.ts";

/** Says why nothing in the org can change, while nothing can. */
export function OrgNotice({
  org,
  team,
  renewer = "An owner",
  follow,
}: {
  org: Org;
  team: TeamAccess;
  /** Who can renew it, where the page knows. */
  renewer?: string;
  follow: Follow;
}) {
  if (changeable(org, team)) return null;
  if (!frozen(org))
    return (
      <Notice
        icon={<IconPause size={16} />}
        title="Team isn't open to your account now"
      >
        You can still read everything here, remove people and leave.
      </Notice>
    );
  if (!renewable(org, team))
    return (
      <Notice icon={<IconPause size={16} />} title={`${org.name} is paused`}>
        Team isn't open to your account now. Nothing is deleted, but nothing new
        can be added.
      </Notice>
    );
  const billing = orgPath(org.id, "billing");
  return (
    <Notice
      icon={<IconHourglass size={16} />}
      tone="warn"
      title={`${org.name} is frozen`}
      actions={
        org.role === "owner" ? (
          <a
            className={btnClass({ small: true })}
            href={billing}
            onClick={follow(billing)}
          >
            Renew Team
          </a>
        ) : undefined
      }
    >
      Its Team plan ended. Nothing is deleted. You can remove things, but
      nothing can be added or changed until it is renewed.
      {org.role === "owner" ? null : ` ${renewer} can renew it.`}
    </Notice>
  );
}
