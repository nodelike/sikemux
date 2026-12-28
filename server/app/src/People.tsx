import type {
  OrgInviteCreated,
  OrgMember,
  OrgRole,
  OrgTeam,
} from "@sikemux/protocol";
import { IconPlus, IconRefresh, IconUsers } from "@shared/ui/Icons";
import { useState } from "react";

import { useClient } from "./client.ts";
import { useGroupNotes, type OrgPart } from "./extensions.tsx";
import { GroupName, GroupPage, GroupTable } from "./Groups.tsx";
import { InviteDialog, InviteTable } from "./Invites.tsx";
import { MemberPage } from "./Member.tsx";
import { orgPath } from "./navigation.ts";
import { OrgNotice } from "./OrgNotice.tsx";
import { changeable, ROLE_WORDS, runs, useLoad } from "./orgs.ts";
import { freeSeats, MemberAvatar, nameOf, SeatCount } from "./Seats.tsx";
import { formatDay } from "./shared/lib/format";
import {
  Badge,
  Btn,
  btnClass,
  Card,
  Crumbs,
  DataTable,
  EmptyState,
  Filters,
  GoMark,
  Notice,
  Page,
  SearchBar,
  Skeleton,
  SkeletonTable,
  Tabs,
  Td,
  Toolbar,
  Tr,
  useToast,
  Who,
  type Column,
} from "./kit/index.ts";

/** Everyone in the org, its open invites and its groups, with a page for each person and group. */
export function PeoplePage({
  version,
  reload,
  onLeft,
  ...place
}: OrgPart & {
  version: number;
  reload: () => Promise<void>;
  onLeft: () => Promise<void>;
}) {
  const { org, team, access, under, follow, go } = place;
  const client = useClient();
  const say = useToast();
  const [dialog, setDialog] = useState<"invite" | "group">();
  const [made, setMade] = useState<OrgInviteCreated>();
  /** Links made since the page opened, which the server never gives again. */
  const [links, setLinks] = useState<Record<string, string>>({});
  const keepLink = (created: OrgInviteCreated) => {
    setMade(created);
    setLinks((last) => ({ ...last, [created.invite.id]: created.link }));
  };
  const manager = runs(org);
  const loaded = useLoad(async () => {
    const routes = await client("see your org");
    const [{ members }, { invites }, { teams }] = await Promise.all([
      routes.listOrgMembers(org.id),
      manager ? routes.listOrgInvites(org.id) : { invites: [] },
      routes.listOrgTeams(org.id),
    ]);
    return { members, invites, teams };
  }, `${version}:${org.role}`);
  /** A group just made, standing in until the list that has it loads. */
  const [started, setStarted] = useState<{
    group: OrgTeam;
    over: NonNullable<typeof loaded.data>;
  }>();
  const { members, invites } = loaded.data ?? {};
  const teams =
    started && started.over === loaded.data
      ? [...started.over.teams, started.group]
      : loaded.data?.teams;
  const open = changeable(org, team);
  const editable = manager && open;
  const part = { ...place, editable };
  const notes = useGroupNotes(part);
  const free = freeSeats(org);
  const [kind, id] = under;
  const list = orgPath(org.id);
  const invitesAt = orgPath(org.id, "people", "invites");
  const groupsAt = orgPath(org.id, "people", "groups");

  const changed = (text: string, undo?: () => Promise<void>) => {
    say(text, undo);
    loaded.again();
    void reload();
  };

  if (loaded.problem)
    return (
      <Page title="People & groups">
        <Card>
          <EmptyState
            title="This page didn't load"
            actions={
              <Btn small onClick={loaded.again}>
                <IconRefresh size={14} />
                Try again
              </Btn>
            }
          >
            {loaded.problem}
          </EmptyState>
        </Card>
      </Page>
    );

  if (id && (kind === "m" || kind === "groups")) {
    const member =
      kind === "m" ? members?.find((each) => each.id === id) : undefined;
    const group =
      kind === "groups" ? teams?.find((each) => each.id === id) : undefined;
    if (loaded.data && !member && !group)
      return (
        <Page
          crumbs={
            <Crumbs
              follow={follow}
              above={[{ name: "People & groups", to: list }]}
              here={kind === "m" ? "Member" : "Group"}
            />
          }
          title={kind === "m" ? "Nobody here" : "No such group"}
          sub={
            kind === "m"
              ? `They may have left ${org.name}.`
              : "It may have been deleted."
          }
        />
      );
    return kind === "m" ? (
      <MemberPage
        key={id}
        part={part}
        member={member}
        soleOwner={
          member?.role === "owner" &&
          members?.filter(({ role }) => role === "owner").length === 1
        }
        groups={teams}
        notes={notes}
        open={open}
        onChanged={changed}
        onLeft={onLeft}
      />
    ) : (
      <GroupPage
        key={id}
        part={part}
        group={group}
        members={members}
        notes={notes}
        onChanged={changed}
      />
    );
  }

  const tab =
    kind === "groups"
      ? groupsAt
      : kind === "invites" && manager
        ? invitesAt
        : list;
  const boss = members?.find(({ role }) => role === "owner")?.name;
  const billing = orgPath(org.id, "billing");
  const bought = !access.plan && !org.preview;
  const full = editable && free === 0;
  const invite = () => {
    setMade(undefined);
    setDialog("invite");
  };

  const primary = !editable ? undefined : tab === groupsAt ? (
    <Btn primary onClick={() => setDialog("group")}>
      <IconPlus size={14} />
      New group
    </Btn>
  ) : full && bought && org.role === "owner" ? (
    <a
      className={btnClass({ primary: true })}
      href={billing}
      onClick={follow(billing)}
    >
      <IconPlus size={14} />
      Add seats
    </a>
  ) : (
    <Btn primary disabled={full} onClick={invite}>
      <IconPlus size={14} />
      Invite people
    </Btn>
  );

  return (
    <Page
      title="People & groups"
      sub={`Who is in ${org.name}, and the groups they belong to.`}
      actions={primary}
      tabs={
        <Tabs
          label="People & groups"
          current={tab}
          follow={follow}
          tabs={[
            { to: list, name: "Members", count: members?.length ?? null },
            ...(manager
              ? [
                  {
                    to: invitesAt,
                    name: "Invites",
                    count: invites?.length ?? null,
                  },
                ]
              : []),
            { to: groupsAt, name: "Groups", count: teams?.length ?? null },
          ]}
        />
      }
      notice={
        open ? (
          full && tab !== groupsAt ? (
            <Notice
              icon={<IconUsers size={16} />}
              title={
                org.preview && !access.plan
                  ? `The preview holds ${org.seats.limit} people`
                  : "Every seat is taken"
              }
            >
              {!bought
                ? "Revoke an invite or remove someone to free a seat."
                : org.role === "owner"
                  ? "Add seats, or revoke an invite to free one."
                  : `Revoke an invite to free one, or ask ${boss ?? "an owner"} to add seats.`}
            </Notice>
          ) : undefined
        ) : (
          <OrgNotice
            org={org}
            team={team}
            renewer={boss ?? undefined}
            follow={follow}
          />
        )
      }
    >
      {tab === list ? (
        <MemberTable
          org={org}
          members={members}
          groups={teams}
          access={access}
          follow={follow}
          onInvite={editable && free > 0 ? invite : undefined}
          asks={manager ? undefined : (boss ?? "an owner")}
        />
      ) : tab === invitesAt ? (
        <>
          <Toolbar>
            <span className="dim">
              Each open invite holds a seat for 7 days.
            </span>
            <SeatCount
              org={org}
              members={members?.length}
              access={access}
              follow={follow}
            />
          </Toolbar>
          <InviteTable
            part={part}
            groups={teams}
            invites={invites}
            open={editable}
            fresh={made?.invite.id}
            links={links}
            onInvite={invite}
            onChanged={changed}
            onSent={(sent) => {
              keepLink(sent);
              setDialog("invite");
              loaded.again();
            }}
          />
        </>
      ) : (
        <GroupTable
          org={org}
          groups={teams}
          members={members}
          notes={notes}
          editable={editable}
          follow={follow}
          onNew={() => setDialog("group")}
        />
      )}

      {!editable ? null : dialog === "invite" ? (
        <InviteDialog
          part={part}
          groups={teams}
          notes={notes}
          made={made}
          onMade={(created) => {
            keepLink(created);
            loaded.again();
            void reload();
          }}
          onAnother={() => setMade(undefined)}
          onClose={() => setDialog(undefined)}
        />
      ) : dialog === "group" ? (
        <GroupName
          org={org}
          onSaved={(created) => {
            setDialog(undefined);
            if (loaded.data) setStarted({ group: created, over: loaded.data });
            changed(`Created ${created.name}`);
            go(orgPath(org.id, "people", "groups", created.id));
          }}
          onClose={() => setDialog(undefined)}
        />
      ) : null}
    </Page>
  );
}

const COLS: Column[] = [
  { name: "Name", width: "minmax(0, 1.6fr)" },
  { name: "Role", width: "132px" },
  { name: "Groups", width: "minmax(0, 1.3fr)", from: "wide" },
  { name: "Joined", width: "112px", from: "mid" },
  { width: "16px", from: "mid" },
];

/** The plural of each role's name, for the filter over the list. */
const FILTERS: [name: string, roles: OrgRole[]][] = [
  ["Owners", ["owner"]],
  ["Admins", ["admin"]],
  ["Project managers", ["project_manager"]],
  ["Members", ["member", "user"]],
  ["Guests", ["guest"]],
];

function MemberTable({
  org,
  members,
  groups,
  access,
  follow,
  onInvite,
  asks,
}: {
  org: OrgPart["org"];
  /** Unset while loading. */
  members?: OrgMember[];
  groups?: OrgTeam[];
  access: OrgPart["access"];
  follow: OrgPart["follow"];
  /** Offered while you are alone here and there is a seat free. */
  onInvite?: () => void;
  /** Who someone that can't invite people asks to. */
  asks?: string;
}) {
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState("all");
  const wanted = query.trim().toLowerCase();
  const groupsOf = (member: OrgMember) =>
    (groups ?? [])
      .filter((group) => group.members.includes(member.id))
      .map(({ name }) => name)
      .join(", ");
  const inFilter = FILTERS.find(([name]) => name === filter)?.[1];
  const shown = members?.filter(
    (member) =>
      (!inFilter || inFilter.includes(member.role)) &&
      `${nameOf(member)} ${groupsOf(member)}`.toLowerCase().includes(wanted),
  );
  const options = [
    { value: "all", name: "Everyone", count: members?.length },
    ...FILTERS.map(([name, roles]) => ({
      value: name,
      name,
      count: members?.filter(({ role }) => roles.includes(role)).length,
    })).filter(({ count }) => count),
  ];

  return (
    <>
      <Toolbar>
        <SearchBar
          label="Find a person or group"
          value={query}
          onChange={setQuery}
        />
        {options.length > 2 ? (
          <Filters
            label="Role"
            options={options}
            value={filter}
            onChange={setFilter}
          />
        ) : !members && org.seats.held > 1 ? (
          <div className="filters" aria-hidden="true">
            {[62, 56, 58, 66].map((size) => (
              <span key={size} className="waiting">
                <Skeleton size={size} />
              </span>
            ))}
          </div>
        ) : null}
        <SeatCount
          org={org}
          members={members?.length}
          access={access}
          follow={follow}
        />
      </Toolbar>
      {!shown ? (
        <SkeletonTable
          label="Members"
          cols={COLS}
          rows={8}
          lead="circle"
          cells={[
            { shape: "pill", size: 62 },
            { size: 140 },
            { size: 62 },
            null,
          ]}
        />
      ) : (
        <DataTable label="Members" cols={COLS}>
          {shown.map((member) => {
            const to = orgPath(org.id, "people", "m", member.id);
            const its = groupsOf(member);
            return (
              <Tr key={member.id}>
                <Td>
                  <Who
                    lead={<MemberAvatar member={member} size={28} />}
                    name={
                      <>
                        <a className="go" href={to} onClick={follow(to)}>
                          {nameOf(member)}
                        </a>
                        {member.you ? <Badge>You</Badge> : null}
                      </>
                    }
                  />
                </Td>
                <Td>
                  <Badge>{ROLE_WORDS[member.role]}</Badge>
                </Td>
                <Td from="wide">
                  <span className={its ? "cut" : "cut dim"} title={its}>
                    {its || "None"}
                  </span>
                </Td>
                <Td from="mid">{formatDay(member.joinedAt, "short")}</Td>
                <Td from="mid" end>
                  <GoMark />
                </Td>
              </Tr>
            );
          })}
          {shown.length ? null : (
            <EmptyState
              title="Nobody matches"
              actions={
                <Btn
                  small
                  onClick={() => {
                    setQuery("");
                    setFilter("all");
                  }}
                >
                  Clear search
                </Btn>
              }
            />
          )}
        </DataTable>
      )}
      {members?.length === 1 && onInvite ? (
        <Card>
          <EmptyState
            title="It's only you here"
            actions={
              <Btn small onClick={onInvite}>
                <IconPlus size={14} />
                Invite people
              </Btn>
            }
          >
            {freeSeats(org)} of {org.seats.limit} seats are free.
          </EmptyState>
        </Card>
      ) : members && asks ? (
        <p className="fine">To bring someone in, ask {asks} for an invite.</p>
      ) : null}
    </>
  );
}
