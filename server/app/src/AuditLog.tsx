import type { Org, OrgAuditEntry, OrgRole } from "@sikemux/protocol";
import {
  IconCreditCard,
  IconGit,
  IconGlobe,
  IconLock,
  IconRefresh,
  IconShieldCheck,
  IconStack,
  IconUsers,
} from "@shared/ui/Icons";
import { useState, type ReactNode } from "react";

import { problemText } from "./api.ts";
import { useClient } from "./client.ts";
import { useAuditWords, type AuditPart } from "./extensions.tsx";
import {
  JOINING_WORDS,
  possessive,
  ROLE_WORDS,
  RULE_WORDS,
  useLoad,
} from "./orgs.ts";
import { formatDay } from "./shared/lib/format";
import {
  Btn,
  Card,
  EmptyState,
  Page,
  Problem,
  Row,
  Rows,
  SearchBar,
  Section,
  Skeleton,
  SkeletonRows,
  Tile,
  Toolbar,
  useAction,
} from "./kit/index.ts";

export function AuditLogPage({ org }: { org: Org }) {
  const client = useClient();
  const more = useAction();
  const wordsOf = useAuditWords(org);
  const [query, setQuery] = useState("");
  const [older, setOlder] = useState<{
    entries: OrgAuditEntry[];
    next?: string | null;
  }>();
  const loaded = useLoad(
    async () => (await client("see the org's log")).listOrgAudit(org.id, {}),
    org.role,
  );
  const page = (children: ReactNode) => (
    <Page title="Audit log" sub={`Changes in ${org.name}, newest first.`}>
      {children}
    </Page>
  );

  if (loaded.problem)
    return page(
      <Card>
        <EmptyState
          title="The log didn't load"
          actions={
            <Btn small onClick={loaded.again}>
              <IconRefresh size={14} />
              Try again
            </Btn>
          }
        >
          {loaded.problem} Entries are still being written.
        </EmptyState>
      </Card>,
    );

  const search = (
    <Toolbar>
      <SearchBar label="Filter entries" value={query} onChange={setQuery} />
    </Toolbar>
  );
  if (!loaded.data)
    return page(
      <>
        {search}
        <Section label={<Skeleton shape="line" size={60} />}>
          <SkeletonRows
            rows={6}
            lead="squircle"
            end={<Skeleton shape="line" size={34} />}
          />
        </Section>
      </>,
    );

  const entries = [...loaded.data.entries, ...(older?.entries ?? [])];
  const next = older ? older.next : loaded.data.next;
  if (entries.length === 0)
    return page(
      <Card>
        <EmptyState title="Nothing here yet">
          Changes to people, policies and settings show up here.
        </EmptyState>
      </Card>,
    );

  const needle = query.trim().toLowerCase();
  const rows = entries
    .map((entry) => {
      const day = new Date(entry.at).setHours(0, 0, 0, 0);
      const added = wordsOf(entry);
      return {
        entry,
        added,
        who: entry.by ?? "Someone",
        line: added ? renderParts(added.words) : auditLine(entry, org),
        day,
        label: dayName(day),
      };
    })
    .filter(({ who, line, label }) =>
      `${who} ${line.text} ${label}`.toLowerCase().includes(needle),
    );
  const loadOlder = () =>
    void more.run(async () => {
      if (!next) return;
      const further = await (
        await client("see the org's log")
      ).listOrgAudit(org.id, { cursor: next });
      setOlder((shown) => ({
        entries: [...(shown?.entries ?? []), ...further.entries],
        next: further.next,
      }));
    }, problemText);

  return page(
    <>
      {search}
      {groupByDay(rows).map(([day, label, list]) => (
        <Section key={day} label={label}>
          <Rows>
            {list.map(({ entry, added, who, line }) => (
              <Row
                key={entry.id}
                lead={
                  <Tile>{added?.icon ?? <Glyph action={entry.action} />}</Tile>
                }
                name={
                  <span className="deed">
                    <b>{who}</b> {line.nodes} {added?.badge}
                  </span>
                }
                end={
                  <time className="dim" dateTime={entry.at}>
                    {new Date(entry.at).toLocaleTimeString(undefined, {
                      hour: "numeric",
                      minute: "2-digit",
                    })}
                  </time>
                }
              />
            ))}
          </Rows>
        </Section>
      ))}
      {rows.length === 0 ? (
        <Card>
          <EmptyState
            title="Nothing matches"
            actions={
              <Btn small onClick={() => setQuery("")}>
                Clear search
              </Btn>
            }
          >
            {next
              ? "Try a shorter word, or load older entries."
              : "Try a shorter word."}
          </EmptyState>
        </Card>
      ) : null}
      <div className="more-below">
        {next ? (
          <Btn busy={more.busy} onClick={loadOlder}>
            Load older entries
          </Btn>
        ) : (
          <p className="fine">That's everything.</p>
        )}
        <Problem>{more.problem}</Problem>
      </div>
    </>,
  );
}

function groupByDay<T extends { day: number; label: string }>(
  rows: T[],
): [number, string, T[]][] {
  const days = new Map<number, { label: string; list: T[] }>();
  for (const row of rows) {
    const group = days.get(row.day);
    if (group) group.list.push(row);
    else days.set(row.day, { label: row.label, list: [row] });
  }
  return [...days.entries()].map(([day, { label, list }]) => [
    day,
    label,
    list,
  ]);
}

const dayStart = (back: number) => {
  const day = new Date();
  day.setHours(0, 0, 0, 0);
  day.setDate(day.getDate() - back);
  return day.getTime();
};

function dayName(day: number): string {
  if (day === dayStart(0)) return "Today";
  if (day === dayStart(1)) return "Yesterday";
  const date = new Date(day);
  if (date.getFullYear() === new Date().getFullYear())
    return date.toLocaleDateString(undefined, {
      day: "numeric",
      month: "long",
    });
  return formatDay(date.toISOString(), "long");
}

function Glyph({ action }: { action: OrgAuditEntry["action"] }) {
  if (action.startsWith("team_")) return <IconStack size={16} />;
  if (action.startsWith("domain_")) return <IconGlobe size={16} />;
  if (action.startsWith("repo_rule_") || action.startsWith("repo_request_"))
    return <IconGit size={16} />;
  if (action === "policy_changed") return <IconShieldCheck size={16} />;
  if (action.startsWith("vault_")) return <IconLock size={16} />;
  if (action.startsWith("plan_") || action === "seats_changed")
    return <IconCreditCard size={16} />;
  return <IconUsers size={16} />;
}

const article = (word: string) => (/^[aeiou]/i.test(word) ? "an" : "a");

const strong = (value: string): AuditPart => ({ b: value });

function renderParts(parts: AuditPart[]): { nodes: ReactNode; text: string } {
  return {
    nodes: parts.map((part, at) =>
      typeof part === "string" ? part : <b key={at}>{part.b}</b>,
    ),
    text: parts
      .map((part) => (typeof part === "string" ? part : part.b))
      .join(""),
  };
}

const entryWords = (kind?: string) =>
  kind === "model-key" ? "a model key" : "an entry";

/** What an entry's actor did, read after their name. */
function auditLine(
  entry: OrgAuditEntry,
  org: Org,
): { nodes: ReactNode; text: string } {
  const about = entry.about ?? "someone";
  const role = (value?: OrgRole) => (value ? ROLE_WORDS[value] : "a member");
  const group = entry.team ?? "a group";
  const domain = entry.domain ?? "a domain";
  switch (entry.action) {
    case "created":
      return renderParts(["made ", strong(org.name)]);
    case "renamed":
      return renderParts([
        "renamed ",
        entry.previousName ? strong(entry.previousName) : "the org",
        " to ",
        strong(entry.name ?? org.name),
      ]);
    case "logo_changed":
      return renderParts(["set the logo"]);
    case "logo_removed":
      return renderParts(["removed the logo"]);
    case "joined":
      return entry.via === "domain"
        ? renderParts([
            "joined through ",
            strong(domain),
            ", as ",
            role(entry.role),
          ])
        : renderParts(["joined with an invite link, as ", role(entry.role)]);
    case "left":
      return renderParts(["left"]);
    case "seat_moved":
      return renderParts([
        "brought their seat over from another account, as ",
        role(entry.role),
      ]);
    case "removed":
      return renderParts(["removed ", strong(about)]);
    case "role_changed":
      return entry.to === "owner"
        ? renderParts(["handed ", strong(about), " ownership"])
        : renderParts([
            "changed ",
            strong(about),
            ...(entry.from ? [" from ", role(entry.from)] : []),
            " to ",
            strong(role(entry.to)),
          ]);
    case "invite_created":
      return renderParts([
        entry.role ? `invited ${article(role(entry.role))} ` : "invited ",
        strong(role(entry.role)),
      ]);
    case "invite_revoked":
      return renderParts(["revoked an invite"]);
    case "seats_changed":
      return entry.seats === undefined
        ? renderParts(["changed the seats"])
        : renderParts([
            "set the seats to ",
            strong(String(entry.seats)),
            ...(entry.atRenewal ? [" from the next renewal"] : []),
          ]);
    case "plan_canceled":
      return renderParts(["canceled the Team plan"]);
    case "plan_resumed":
      return renderParts(["kept the Team plan going"]);
    case "team_created":
      return renderParts(["made the group ", strong(group)]);
    case "team_renamed":
      return renderParts([
        "renamed ",
        entry.previousName ? strong(entry.previousName) : "a group",
        " to ",
        strong(group),
      ]);
    case "team_deleted":
      return renderParts(["deleted the group ", strong(group)]);
    case "team_member_added":
      return renderParts(["added ", strong(about), " to ", strong(group)]);
    case "team_member_removed":
      return renderParts(["took ", strong(about), " off ", strong(group)]);
    case "domain_added":
      return renderParts(["added ", strong(domain)]);
    case "domain_verified":
      return renderParts(["verified ", strong(domain)]);
    case "domain_joining_changed":
      return entry.joining
        ? renderParts([
            "set ",
            strong(domain),
            " to ",
            strong(JOINING_WORDS[entry.joining].toLowerCase()),
          ])
        : renderParts(["changed how people join through ", strong(domain)]);
    case "domain_ours_changed":
      return entry.ours === false
        ? renderParts([
            "said addresses at ",
            strong(domain),
            ` aren't ${possessive(org.name)} own any more`,
          ])
        : renderParts([
            "said addresses at ",
            strong(domain),
            ` are ${possessive(org.name)} own`,
          ]);
    case "domain_removed":
      return renderParts(["removed ", strong(domain)]);
    case "repo_rule_added":
      return renderParts([
        "allowed ",
        strong(entry.repoRule ?? "a repository"),
      ]);
    case "repo_rule_removed":
      return renderParts([
        "removed ",
        strong(entry.repoRule ?? "a repository"),
        " from allowed repositories",
      ]);
    case "repo_request_created":
      return renderParts([
        "requested approval for ",
        strong(entry.repoRule ?? "a repository"),
      ]);
    case "repo_request_approved":
      return renderParts([
        "approved ",
        strong(entry.repoRule ?? "a repository"),
        ...(entry.about ? [" for ", strong(about)] : []),
      ]);
    case "repo_request_denied":
      return renderParts([
        "denied ",
        strong(entry.repoRule ?? "a repository"),
        ...(entry.about ? [" for ", strong(about)] : []),
      ]);
    case "policy_changed":
      if (entry.ruleAdding)
        return renderParts([
          "set who can add a rule to ",
          strong(RULE_WORDS[entry.ruleAdding].toLowerCase()),
        ]);
      if (entry.asking !== undefined)
        return renderParts([
          "turned teammates' agents asking ",
          strong(entry.asking ? "on" : "off"),
        ]);
      if (entry.dailyQuestions !== undefined)
        return renderParts([
          "set questions a day per person to ",
          strong(String(entry.dailyQuestions)),
        ]);
      return renderParts(["changed the policy"]);
    case "vault_created":
      return renderParts([`made ${possessive(org.name)} vault`]);
    case "vault_host_added":
      return renderParts([
        "let ",
        entry.about ? strong(possessive(entry.about)) : "a",
        " computer",
        ...(entry.computer ? [" “", strong(entry.computer), "”"] : []),
        " open the vault, from their own computer",
      ]);
    case "vault_rotated":
      return renderParts([
        "replaced the vault's key from their computer after a computer left",
      ]);
    case "vault_entry_written":
      return renderParts([
        "saved ",
        entryWords(entry.entryKind),
        " in the vault",
      ]);
    case "vault_entry_removed":
      return renderParts([
        "removed ",
        entryWords(entry.entryKind),
        " from the vault",
      ]);
    case "vault_remade": {
      const entriesCount = entry.droppedEntries ?? 0;
      const computersCount = entry.droppedComputers ?? 0;
      return renderParts([
        "made the vault again from their computer after no computer could open it, and dropped ",
        strong(`${entriesCount} ${entriesCount === 1 ? "entry" : "entries"}`),
        " and ",
        strong(
          `${computersCount} ${computersCount === 1 ? "computer's key" : "computers' keys"}`,
        ),
      ]);
    }
  }
}
