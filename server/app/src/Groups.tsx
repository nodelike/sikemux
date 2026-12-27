import type { Org, OrgMember, OrgTeam } from "@sikemux/protocol";
import {
  IconLock,
  IconPencil,
  IconPlus,
  IconTrash,
  IconUsers,
} from "@shared/ui/Icons";
import { useState, type ReactNode } from "react";

import { problemText } from "./api.ts";
import { useClient } from "./client.ts";
import { useGroupTabs, type GroupNotes, type SlotPart } from "./extensions.tsx";
import { withTabs } from "./ExtraTabs.tsx";
import { orgPath } from "./navigation.ts";
import { ROLE_WORDS } from "./orgs.ts";
import { Picker } from "./Picker.tsx";
import { MemberAvatar, nameOf } from "./Seats.tsx";
import { formatDay } from "./shared/lib/format";
import {
  ActionMenu,
  Badge,
  Btn,
  Confirm,
  Crumbs,
  DataTable,
  EmptyState,
  Field,
  GoMark,
  Labelled,
  Modal,
  Page,
  Problem,
  SearchBar,
  Skeleton,
  SkeletonTable,
  Td,
  Tile,
  Toolbar,
  Tr,
  useAction,
  Who,
  type Column,
  type Follow,
} from "./kit/index.ts";

const COLS: Column[] = [
  { name: "Group", width: "minmax(0, 2fr)" },
  { name: "Members", width: "minmax(120px, 1fr)" },
  { name: "Created", width: "112px", from: "mid" },
  { width: "16px", from: "mid" },
];

export function GroupTable({
  org,
  groups,
  members,
  notes,
  editable,
  follow,
  onNew,
}: {
  org: Org;
  /** Unset while loading. */
  groups?: OrgTeam[];
  members?: OrgMember[];
  notes: GroupNotes;
  editable: boolean;
  follow: Follow;
  onNew: () => void;
}) {
  const [query, setQuery] = useState("");
  const wanted = query.trim().toLowerCase();
  const shown = groups?.filter(({ name }) =>
    name.toLowerCase().includes(wanted),
  );
  return (
    <>
      <Toolbar>
        <SearchBar label="Find a group" value={query} onChange={setQuery} />
      </Toolbar>
      {!shown ? (
        <SkeletonTable
          label="Groups"
          cols={COLS}
          rows={4}
          lead="squircle"
          cells={[{ size: 72 }, { size: 62 }, null]}
        />
      ) : (
        <DataTable label="Groups" cols={COLS}>
          {shown.map((group) => {
            const to = orgPath(org.id, "people", "groups", group.id);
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
                      <>
                        <a className="go" href={to} onClick={follow(to)}>
                          {group.name}
                        </a>
                        {notes.badge?.(group.id)}
                      </>
                    }
                  />
                </Td>
                <Td>
                  {group.members.length}
                  <span className="avs" aria-hidden="true">
                    {(members ?? [])
                      .filter(({ id }) => group.members.includes(id))
                      .slice(0, 4)
                      .map((member) => (
                        <MemberAvatar
                          key={member.id}
                          member={member}
                          size={20}
                        />
                      ))}
                  </span>
                </Td>
                <Td from="mid">{formatDay(group.createdAt, "short")}</Td>
                <Td from="mid" end>
                  <GoMark />
                </Td>
              </Tr>
            );
          })}
          {shown.length ? null : wanted ? (
            <EmptyState
              title="No group matches"
              actions={
                <Btn small onClick={() => setQuery("")}>
                  Clear search
                </Btn>
              }
            />
          ) : (
            <EmptyState
              title="No groups yet"
              actions={
                editable ? (
                  <Btn small onClick={onNew}>
                    <IconPlus size={14} />
                    New group
                  </Btn>
                ) : undefined
              }
            >
              A group is a named list of people, so agents can point at all of
              them at once.
            </EmptyState>
          )}
        </DataTable>
      )}
    </>
  );
}

const people = (sourced: boolean): Column[] => [
  { name: "Name", width: "minmax(0, 1.6fr)" },
  { name: "Role", width: "minmax(130px, 0.7fr)", from: "mid" },
  ...(sourced
    ? [{ name: "Source", width: "minmax(0, 1fr)", from: "mid" as const }]
    : []),
  { name: "Joined", width: "112px", from: "wide" },
  { width: "88px" },
];

/** Stands where Remove would, saying why there is none. */
export function Held({ why }: { why: string }) {
  return (
    <span className="dim" role="img" aria-label={why} title={why}>
      <IconLock size={14} />
    </span>
  );
}

export function GroupPage({
  part,
  group,
  members,
  notes,
  onChanged,
}: {
  part: SlotPart;
  /** Unset while loading. */
  group?: OrgTeam;
  members?: OrgMember[];
  notes: GroupNotes;
  onChanged: (text: string, undo?: () => Promise<void>) => void;
}) {
  const { org, editable, follow, go } = part;
  const client = useClient();
  const [query, setQuery] = useState("");
  const [dialog, setDialog] = useState<"add" | "rename" | "delete">();
  const [removing, setRemoving] = useState<string>();
  const [problem, setProblem] = useState<string>();
  const list = orgPath(org.id, "people", "groups");
  const inside = group
    ? members?.filter(({ id }) => group.members.includes(id))
    : undefined;
  const wanted = query.trim().toLowerCase();
  const shown = inside?.filter((member) =>
    nameOf(member).toLowerCase().includes(wanted),
  );
  const close = () => setDialog(undefined);
  const { source } = notes;
  const locked = group && notes.locked?.(group.id);
  const fills = editable && !locked;
  const extra = useGroupTabs(part, group);
  const [, id = ""] = part.under;
  const { tabs, body } = withTabs({
    label: "Group",
    home: {
      to: `${list}/${id}`,
      name: "Members",
      count: inside?.length ?? null,
    },
    extra,
    at: part.under[2],
    follow,
  });

  const put = async (id: string, member: OrgMember, on: boolean) => {
    const routes = await client("change a group");
    if (on) await routes.addOrgTeamMember(org.id, id, member.id);
    else await routes.removeOrgTeamMember(org.id, id, member.id);
  };

  const remove = async ({ id, name }: OrgTeam, member: OrgMember) => {
    setRemoving(member.id);
    setProblem(undefined);
    try {
      await put(id, member, false);
      onChanged(`Removed ${nameOf(member)} from ${name}`, async () => {
        await put(id, member, true);
        onChanged(`${nameOf(member)} is back in ${name}`);
      });
    } catch (error) {
      setProblem(`${problemText(error)} The group is unchanged.`);
    } finally {
      setRemoving(undefined);
    }
  };

  const addPeople = (
    <Btn onClick={() => setDialog("add")}>
      <IconPlus size={14} />
      Add members
    </Btn>
  );

  return (
    <Page
      crumbs={
        <Crumbs
          follow={follow}
          above={[
            { name: "People & groups", to: orgPath(org.id) },
            { name: "Groups", to: list },
          ]}
          here={group?.name ?? <Skeleton size={90} />}
        />
      }
      lead={
        <Tile>
          <IconUsers size={16} />
        </Tile>
      }
      title={
        group ? (
          <>
            {group.name}
            {notes.badge?.(group.id)}
          </>
        ) : (
          <Skeleton size={150} />
        )
      }
      tabs={tabs}
      notice={group && !body ? notes.notice?.(group.id) : undefined}
      sub={
        group ? (
          `Created ${formatDay(group.createdAt, "long")}`
        ) : (
          <Skeleton size={130} />
        )
      }
      actions={
        group && editable ? (
          <>
            <Btn onClick={() => setDialog("rename")}>
              <IconPencil size={14} />
              Rename
            </Btn>
            <ActionMenu
              label={`More for ${group.name}`}
              options={[
                {
                  key: "delete",
                  name: "Delete group",
                  detail: "The people in it stay in the org",
                  icon: <IconTrash size={15} />,
                  bad: true,
                  choose: () => setDialog("delete"),
                },
              ]}
            />
          </>
        ) : undefined
      }
    >
      {body ? null : (
        <Toolbar>
          <SearchBar label="Find a member" value={query} onChange={setQuery} />
          <span className="grow" />
          {group && fills ? addPeople : null}
        </Toolbar>
      )}
      <Problem>{problem}</Problem>
      {body ? (
        body
      ) : !group || !shown ? (
        <SkeletonTable
          label="Members"
          cols={people(Boolean(source))}
          rows={5}
          lead="circle"
          cells={[
            { shape: "pill", size: 62 },
            ...(source ? [{ size: 90 }] : []),
            { size: 62 },
            null,
          ]}
        />
      ) : (
        <DataTable
          label={`Members of ${group.name}`}
          cols={people(Boolean(source))}
        >
          {shown.map((member) => {
            const to = orgPath(org.id, "people", "m", member.id);
            const came = source?.(group.id, member.id);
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
                <Td from="mid">
                  <Badge>{ROLE_WORDS[member.role]}</Badge>
                </Td>
                {came ? <Td from="mid">{came}</Td> : null}
                <Td from="wide">{formatDay(member.joinedAt, "short")}</Td>
                <Td end>
                  {locked ? (
                    <Held why={locked} />
                  ) : editable ? (
                    <Btn
                      quiet
                      small
                      aria-label={`Remove ${nameOf(member)} from ${group.name}`}
                      busy={removing === member.id}
                      onClick={() => void remove(group, member)}
                    >
                      Remove
                    </Btn>
                  ) : null}
                </Td>
              </Tr>
            );
          })}
          {shown.length ? null : wanted ? (
            <EmptyState title="Nobody matches" />
          ) : (
            <EmptyState
              title="Nobody here yet"
              actions={fills ? addPeople : undefined}
            >
              {locked ?? `Add people from ${org.name}.`}
            </EmptyState>
          )}
        </DataTable>
      )}

      {!group || !editable ? null : dialog === "add" && !locked ? (
        <Picker
          title={`Add members to ${group.name}`}
          find="Find a person"
          none="Everyone is already here."
          picks={(members ?? [])
            .filter(({ id }) => !group.members.includes(id))
            .map((member) => ({
              id: member.id,
              lead: <MemberAvatar member={member} size={28} />,
              name: nameOf(member),
              detail: ROLE_WORDS[member.role],
            }))}
          add={async (id) => {
            const member = members?.find((each) => each.id === id);
            if (!member) return;
            await put(group.id, member, true);
            onChanged(`Added ${nameOf(member)} to ${group.name}`);
          }}
          onClose={close}
        />
      ) : dialog === "rename" ? (
        <GroupName
          org={org}
          group={group}
          onSaved={(saved) => {
            close();
            onChanged(`${group.name} is now ${saved.name}`);
          }}
          onClose={close}
        />
      ) : dialog === "delete" ? (
        <DeleteGroup
          org={org}
          group={group}
          also={notes.deleting?.(group.id)}
          onDeleted={() => {
            go(list);
            onChanged(`Deleted ${group.name}`);
          }}
          onClose={close}
        />
      ) : null}
    </Page>
  );
}

/** Names a new group, or renames one. */
export function GroupName({
  org,
  group,
  onSaved,
  onClose,
}: {
  org: Org;
  group?: OrgTeam;
  onSaved: (saved: OrgTeam) => void;
  onClose: () => void;
}) {
  const client = useClient();
  const action = useAction();
  const [name, setName] = useState(group?.name ?? "");
  const wanted = name.trim();
  const ready = wanted !== "" && wanted !== group?.name;
  return (
    <Modal
      title={group ? `Rename ${group.name}` : "New group"}
      busy={action.busy}
      onClose={onClose}
      onSubmit={() => {
        if (!ready) return;
        void action.run(
          async () => {
            const routes = await client("save a group");
            onSaved(
              group
                ? await routes.renameOrgTeam(org.id, group.id, { name: wanted })
                : await routes.createOrgTeam(org.id, { name: wanted }),
            );
          },
          (error) =>
            `${problemText(error)} ${group ? "Its name is unchanged." : "No group was made."}`,
        );
      }}
      foot={
        <>
          <Btn quiet disabled={action.busy} onClick={onClose}>
            Cancel
          </Btn>
          <Btn primary type="submit" busy={action.busy} disabled={!ready}>
            {group ? "Rename" : "Create group"}
          </Btn>
        </>
      }
    >
      <Labelled name="Name">
        <Field
          placeholder="Platform"
          value={name}
          maxLength={64}
          onChange={(event) => setName(event.target.value)}
        />
      </Labelled>
      {group ? null : <p className="hint">You add its people next.</p>}
      <Problem>{action.problem}</Problem>
    </Modal>
  );
}

function DeleteGroup({
  org,
  group,
  also,
  onDeleted,
  onClose,
}: {
  org: Org;
  group: OrgTeam;
  also: ReactNode;
  onDeleted: () => void;
  onClose: () => void;
}) {
  const client = useClient();
  const action = useAction();
  return (
    <Confirm
      danger
      title={`Delete ${group.name}?`}
      busy={action.busy}
      problem={action.problem}
      label="Delete group"
      onCancel={onClose}
      onConfirm={() =>
        void action.run(
          async () => {
            await (
              await client("delete a group")
            ).deleteOrgTeam(org.id, group.id);
            onDeleted();
          },
          (error) => `${problemText(error)} The group is still there.`,
        )
      }
    >
      {also}
      <p>The people in it stay in {org.name}.</p>
    </Confirm>
  );
}
