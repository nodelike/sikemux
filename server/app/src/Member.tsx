import type { OrgMember, OrgRole, OrgTeam } from "@sikemux/protocol";
import { IconPlus, IconUsers } from "@shared/ui/Icons";
import { useState } from "react";

import { problemText } from "./api.ts";
import { useClient } from "./client.ts";
import {
  roles,
  useMemberTabs,
  type GroupNotes,
  type SlotPart,
} from "./extensions.tsx";
import { withTabs } from "./ExtraTabs.tsx";
import { Held } from "./Groups.tsx";
import { LeaveOrg } from "./LeaveOrg.tsx";
import { orgPath } from "./navigation.ts";
import { manages, ROLE_WORDS } from "./orgs.ts";
import { Picker } from "./Picker.tsx";
import { MemberAvatar, nameOf } from "./Seats.tsx";
import { formatDay } from "./shared/lib/format";
import {
  Badge,
  Btn,
  Confirm,
  Crumbs,
  DataTable,
  EmptyState,
  Page,
  Problem,
  SearchBar,
  Select,
  Skeleton,
  SkeletonTable,
  Td,
  Tile,
  Toolbar,
  Tr,
  useAction,
  Who,
  type Column,
} from "./kit/index.ts";

const cols = (sourced: boolean): Column[] => [
  { name: "Group", width: "minmax(0, 1.6fr)" },
  ...(sourced
    ? [{ name: "Source", width: "minmax(0, 1fr)", from: "mid" as const }]
    : []),
  { name: "Members", width: "112px", from: "mid" },
  { width: "88px" },
];

/** One person in the org: their role, their groups, and taking them out. */
export function MemberPage({
  part,
  member,
  soleOwner,
  groups,
  notes,
  open,
  onChanged,
  onLeft,
}: {
  part: SlotPart;
  /** Unset while loading. */
  member?: OrgMember;
  /** Whether the org has no owner but this one. */
  soleOwner: boolean;
  groups?: OrgTeam[];
  notes: GroupNotes;
  /** Whether the org takes changes at all. */
  open: boolean;
  onChanged: (text: string, undo?: () => Promise<void>) => void;
  onLeft: () => Promise<void>;
}) {
  const { org, access, editable, follow, go } = part;
  const client = useClient();
  const action = useAction();
  const [query, setQuery] = useState("");
  const [dialog, setDialog] = useState<"owner" | "remove" | "leave" | "add">();
  const [removing, setRemoving] = useState<string>();
  const [problem, setProblem] = useState<string>();
  const people = orgPath(org.id);
  const name = member ? nameOf(member) : "";
  const managed = Boolean(
    member && !member.you && open && manages(org.role, member.role),
  );
  const removable = Boolean(
    member && !member.you && manages(org.role, member.role),
  );
  const wanted = query.trim().toLowerCase();
  const mine = member
    ? groups?.filter((group) => group.members.includes(member.id))
    : undefined;
  const shown = mine?.filter((group) =>
    group.name.toLowerCase().includes(wanted),
  );
  const { source } = notes;
  const extra = useMemberTabs(part, member);
  const [, id = ""] = part.under;
  const { tabs, body } = withTabs({
    label: "Member",
    home: {
      to: orgPath(org.id, "people", "m", id),
      name: "Groups",
      count: mine?.length ?? null,
    },
    extra,
    at: part.under[2],
    follow,
  });
  const others = member
    ? (groups ?? []).filter(
        ({ id, members }) =>
          !members.includes(member.id) && !notes.locked?.(id),
      )
    : [];

  const ask = (next: typeof dialog) => {
    action.clear();
    setProblem(undefined);
    setDialog(next);
  };

  const putRole = async (id: string, role: OrgRole) => {
    await (
      await client("change a role")
    ).setOrgMemberRole(org.id, id, { role });
  };

  const setRole = ({ id, role: before }: OrgMember, role: OrgRole) => {
    const asked = dialog === "owner";
    void action.run(
      async () => {
        await putRole(id, role);
        setDialog(undefined);
        onChanged(`${name} is now ${ROLE_WORDS[role]}`, async () => {
          await putRole(id, before);
          onChanged(`${name} is ${ROLE_WORDS[before]} again`);
        });
      },
      (error) => {
        const words = `${problemText(error)} Their role is unchanged.`;
        if (!asked) setProblem(words);
        return words;
      },
    );
  };

  const put = async (group: OrgTeam, id: string, on: boolean) => {
    const routes = await client("change a group");
    if (on) await routes.addOrgTeamMember(org.id, group.id, id);
    else await routes.removeOrgTeamMember(org.id, group.id, id);
  };

  const takeOut = async (group: OrgTeam, id: string) => {
    setRemoving(group.id);
    setProblem(undefined);
    try {
      await put(group, id, false);
      onChanged(`Removed ${name} from ${group.name}`, async () => {
        await put(group, id, true);
        onChanged(`${name} is back in ${group.name}`);
      });
    } catch (error) {
      setProblem(`${problemText(error)} The group is unchanged.`);
    } finally {
      setRemoving(undefined);
    }
  };

  return (
    <Page
      crumbs={
        <Crumbs
          follow={follow}
          above={[{ name: "People & groups", to: people }]}
          here={member ? name : <Skeleton size={90} />}
        />
      }
      tabs={tabs}
      lead={
        member ? (
          <MemberAvatar member={member} size={40} />
        ) : (
          <Skeleton shape="circle" size={40} />
        )
      }
      title={
        member ? (
          <>
            {name}
            {member.you ? <Badge>You</Badge> : null}
          </>
        ) : (
          <Skeleton size={150} />
        )
      }
      sub={
        member ? (
          `Joined ${formatDay(member.joinedAt, "long")}`
        ) : (
          <Skeleton size={120} />
        )
      }
      actions={
        !member ? undefined : (
          <>
            {managed ? (
              <Select
                label={`${name}'s role`}
                disabled={action.busy}
                options={roles
                  .filter(({ role }) => manages(org.role, role))
                  .map(({ role, detail }) => ({
                    key: role,
                    name: ROLE_WORDS[role],
                    detail,
                    chosen: ROLE_WORDS[role] === ROLE_WORDS[member.role],
                    choose: () => {
                      if (ROLE_WORDS[role] === ROLE_WORDS[member.role]) return;
                      if (role === "owner") ask("owner");
                      else {
                        ask(undefined);
                        setRole(member, role);
                      }
                    },
                  }))}
              />
            ) : (
              <Badge>{ROLE_WORDS[member.role]}</Badge>
            )}
            {member.you ? (
              <Btn bad disabled={soleOwner} onClick={() => ask("leave")}>
                Leave org
              </Btn>
            ) : removable ? (
              <Btn bad onClick={() => ask("remove")}>
                Remove
              </Btn>
            ) : null}
          </>
        )
      }
    >
      {member?.you && soleOwner ? (
        <p className="fine">
          You're the only owner. Make someone else an owner before you leave.
        </p>
      ) : null}
      {body ? null : (
        <Toolbar>
          <SearchBar label="Find a group" value={query} onChange={setQuery} />
          <span className="grow" />
          {member && editable && others.length ? (
            <Btn onClick={() => ask("add")}>
              <IconPlus size={14} />
              Add to group
            </Btn>
          ) : null}
        </Toolbar>
      )}
      <Problem>{problem}</Problem>
      {body ? (
        body
      ) : !member || !shown ? (
        <SkeletonTable
          label="Groups"
          cols={cols(Boolean(source))}
          rows={3}
          lead="squircle"
          cells={[...(source ? [{ size: 90 }] : []), { size: 24 }, null]}
        />
      ) : (
        <DataTable label={`${name}'s groups`} cols={cols(Boolean(source))}>
          {shown.map((group) => {
            const to = orgPath(org.id, "people", "groups", group.id);
            const came = source?.(group.id, member.id);
            const locked = notes.locked?.(group.id);
            return (
              <Tr key={group.id}>
                <Td>
                  <Who
                    lead={
                      <Tile>
                        <IconUsers size={15} />
                      </Tile>
                    }
                    name={
                      <a className="go" href={to} onClick={follow(to)}>
                        {group.name}
                      </a>
                    }
                  />
                </Td>
                {came ? <Td from="mid">{came}</Td> : null}
                <Td from="mid">{group.members.length}</Td>
                <Td end>
                  {locked ? (
                    <Held why={locked} />
                  ) : editable ? (
                    <Btn
                      quiet
                      small
                      aria-label={`Remove ${name} from ${group.name}`}
                      busy={removing === group.id}
                      onClick={() => void takeOut(group, member.id)}
                    >
                      Remove
                    </Btn>
                  ) : null}
                </Td>
              </Tr>
            );
          })}
          {shown.length ? null : (
            <EmptyState title={wanted ? "No group matches" : "In no groups"} />
          )}
        </DataTable>
      )}

      {!member ? null : dialog === "owner" ? (
        <Confirm
          title={`Make ${name} an owner?`}
          busy={action.busy}
          problem={action.problem}
          label="Make owner"
          onCancel={() => setDialog(undefined)}
          onConfirm={() => setRole(member, "owner")}
        >
          <p>
            Owners can do everything in {org.name}
            {access.plan ? "" : ", including billing"}. You stay an owner too.
          </p>
        </Confirm>
      ) : dialog === "remove" ? (
        <Confirm
          danger
          title={`Remove ${name} from ${org.name}?`}
          busy={action.busy}
          problem={action.problem}
          label="Remove"
          onCancel={() => setDialog(undefined)}
          onConfirm={() =>
            void action.run(
              async () => {
                await (
                  await client("remove someone")
                ).removeOrgMember(org.id, member.id);
                go(people);
                onChanged(`Removed ${name}. Their seat is free.`);
              },
              (error) => `${problemText(error)} They are still in the org.`,
            )
          }
        >
          <p>
            They lose access to {org.name} at once, and their seat is free
            again. Their own hosts stay theirs.
          </p>
        </Confirm>
      ) : dialog === "leave" ? (
        <LeaveOrg
          org={org}
          onCancel={() => setDialog(undefined)}
          onLeft={onLeft}
        />
      ) : dialog === "add" ? (
        <Picker
          title={`Add ${name} to a group`}
          find="Find a group"
          none="Already in every group."
          picks={others.map((group) => ({
            id: group.id,
            lead: (
              <Tile>
                <IconUsers size={15} />
              </Tile>
            ),
            name: group.name,
            detail: `${group.members.length} ${group.members.length === 1 ? "member" : "members"}`,
          }))}
          add={async (id) => {
            const group = others.find((each) => each.id === id);
            if (!group) return;
            await put(group, member.id, true);
            onChanged(`Added ${name} to ${group.name}`);
          }}
          onClose={() => setDialog(undefined)}
        />
      ) : null}
    </Page>
  );
}
