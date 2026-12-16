import type {
  Org,
  OrgRepoRequest,
  OrgRepoRule,
  TeamAccess,
} from "@sikemux/protocol";
import { formatDay } from "./shared/lib/format";
import { IconHourglass, IconMore, IconPause } from "@shared/ui/Icons";
import { useState } from "react";

import { problemText } from "./api.ts";
import { useClient } from "./client.ts";
import { iconMark } from "./marks.ts";
import "./members.css";
import { changeable, frozen, renewable, runs, useLoad } from "./orgs.ts";
import { orgScene } from "./scenes.ts";
import {
  Btn,
  Confirm,
  Nothing,
  Notice,
  Page,
  Popover,
  Problem,
  Seal,
  Section,
  useAction,
  useToast,
} from "./ui.tsx";

function ruleSlug(rule: OrgRepoRule): string {
  return rule.repo
    ? `${rule.host}/${rule.owner}/${rule.repo}`
    : `${rule.host}/${rule.owner}`;
}

function relativeTime(iso: string): string {
  const diffSeconds = Math.round((Date.parse(iso) - Date.now()) / 1000);
  if (!Number.isFinite(diffSeconds)) return formatDay(iso, "short");
  const abs = Math.abs(diffSeconds);
  const rtf = new Intl.RelativeTimeFormat(undefined, { numeric: "auto" });
  if (abs < 60) return "just now";
  const minutes = Math.round(diffSeconds / 60);
  if (Math.abs(minutes) < 60) return rtf.format(minutes, "minute");
  const hours = Math.round(diffSeconds / 3600);
  if (Math.abs(hours) < 24) return rtf.format(hours, "hour");
  const days = Math.round(diffSeconds / 86_400);
  if (Math.abs(days) < 30) return rtf.format(days, "day");
  return formatDay(iso, "short");
}

export function ReposPage({ org, team }: { org: Org; team: TeamAccess }) {
  const client = useClient();
  const say = useToast();
  const loaded = useLoad(async () => {
    const api = await client("see your allowed repositories");
    const [ruleList, requestList] = await Promise.all([
      api.listOrgRepoRules(org.id),
      api.listOrgRepoRequests(org.id),
    ]);
    return { rules: ruleList.rules, requests: requestList.requests };
  }, `${org.id}:${org.role}`);
  const canManage = runs(org);
  const open = canManage && changeable(org, team);
  const ended = renewable(org, team);
  const scene = orgScene(org.id);
  const mark = iconMark("git");
  const rules = loaded.data?.rules;
  const requests = loaded.data?.requests ?? [];

  const changed = (text: string) => {
    say(text);
    loaded.again();
  };

  if (loaded.problem)
    return (
      <Page
        title="Repositories"
        lede="Git orgs and repositories that automatically connect for members."
        mark={mark}
        scene={scene}
        tone="failed"
      >
        <Nothing
          title="Repositories didn't load"
          actions={<Btn onClick={loaded.again}>Try again</Btn>}
        >
          {loaded.problem} Nothing in the org has changed.
        </Nothing>
      </Page>
    );

  const notice =
    canManage && frozen(org) ? (
      ended ? (
        <Notice
          icon={<IconHourglass size={17} />}
          tone="cold"
          title={`${org.name} is frozen`}
        >
          Its Team plan ended. You can still remove an allowed repository.
        </Notice>
      ) : (
        <Notice icon={<IconPause size={17} />} title={`${org.name} is paused`}>
          Team isn't open to your account now. You can still remove an allowed
          repository.
        </Notice>
      )
    ) : canManage && !open && rules ? (
      <Notice
        icon={<IconPause size={17} />}
        title="Team isn't open to your account now"
      >
        You can still remove an allowed repository.
      </Notice>
    ) : null;

  return (
    <Page
      title="Repositories"
      lede="Git orgs and repositories that automatically connect for members."
      notice={notice}
      mark={mark}
      scene={scene}
      tone={frozen(org) ? "waiting" : undefined}
    >
      {!rules ? (
        <ReposSkeleton />
      ) : (
        <>
          <p className="note">
            {canManage
              ? "Add a Git org prefix (like bitbucket.org/acme or github.com/acme) or a single repository. Matching local repos on members' hosts automatically connect to this org. Once at least one rule is added, members can only connect matching repositories and can request approval for others; source code, local paths, tasks, and encrypted org rules never leave their hosts."
              : `Set by ${org.name}'s owners and admins. Matching local repos on your hosts automatically connect to ${org.name}, and you can request approval for unlisted repositories. Source code, local paths, tasks, and encrypted org rules never leave your host.`}
          </p>
          {requests.length > 0 ? (
            <Section label="Pending approval requests" count={requests.length}>
              <div className="m-repo-reqs">
                {requests.map((request) => (
                  <RepoRequestRow
                    key={request.id}
                    org={org}
                    request={request}
                    canDecide={open}
                    canManage={canManage}
                    onChanged={changed}
                  />
                ))}
              </div>
            </Section>
          ) : null}
          {rules.length === 0 ? (
            <Nothing
              title={
                open ? "Allow your team's Git orgs" : "No allowed repositories"
              }
              actions={
                open ? (
                  <div className="m-empty-add">
                    <AddRepoRule org={org} onAdded={changed} />
                  </div>
                ) : undefined
              }
            >
              {open
                ? "Add a Git org prefix or repository slug so matching local repos automatically connect for members."
                : !canManage
                  ? "Ask an owner or admin to add your Git orgs or repositories here."
                  : ended
                    ? "The org is frozen. Allowed repositories can be added again when an owner renews Team."
                    : frozen(org)
                      ? `${org.name} is paused. Team isn't open to your account now. Nothing is deleted.`
                      : "Team isn't open to your account now."}
            </Nothing>
          ) : (
            <div className="m-doms">
              {rules.map((rule) => (
                <RepoRuleRow
                  key={rule.id}
                  org={org}
                  rule={rule}
                  canManage={canManage}
                  onChanged={changed}
                />
              ))}
              {open ? (
                <Section
                  label="Add Git org or repository"
                  className="m-dom-another"
                >
                  <AddRepoRule org={org} onAdded={changed} />
                </Section>
              ) : null}
            </div>
          )}
        </>
      )}
    </Page>
  );
}

function ReposSkeleton() {
  return (
    <div className="m-sklist m-dom-sk" aria-busy="true">
      {Array.from({ length: 2 }, (_, at) => (
        <div key={at}>
          <span className="skel m-skel-av" />
          <span>
            <span
              className="skel m-skel-bar"
              style={{ width: 170 + at * 50 }}
            />
            <span
              className="skel m-skel-bar"
              style={{ width: 250 + at * 30 }}
            />
          </span>
        </div>
      ))}
    </div>
  );
}

function AddRepoRule({
  org,
  onAdded,
}: {
  org: Org;
  onAdded: (text: string) => void;
}) {
  const client = useClient();
  const action = useAction();
  const [target, setTarget] = useState("");

  return (
    <form
      className="m-add-form"
      onSubmit={(event) => {
        event.preventDefault();
        const wanted = target.trim();
        if (!wanted) return;
        void action.run(
          async () => {
            const added = await (
              await client("add an allowed repository")
            ).addOrgRepoRule(org.id, { target: wanted });
            setTarget("");
            onAdded(`Added ${ruleSlug(added)}`);
          },
          (error) => `${problemText(error)} Nothing was added.`,
        );
      }}
    >
      <Problem>{action.problem}</Problem>
      <div className="m-add">
        <input
          className="field"
          placeholder="github.com/acme or bitbucket.org/acme/web"
          aria-label="Git org prefix or repository URL"
          value={target}
          maxLength={512}
          disabled={action.busy}
          onChange={(event) => setTarget(event.target.value)}
        />
        <Btn type="submit" busy={action.busy} disabled={!target.trim()}>
          Add
        </Btn>
      </div>
    </form>
  );
}

function RepoRuleRow({
  org,
  rule,
  canManage,
  onChanged,
}: {
  org: Org;
  rule: OrgRepoRule;
  canManage: boolean;
  onChanged: (text: string) => void;
}) {
  const [removing, setRemoving] = useState(false);
  const slug = ruleSlug(rule);

  return (
    <section className="m-dom">
      <div className="m-dh">
        <div className="m-dh-main">
          <h2>{slug}</h2>
          <Seal tone="ok">
            {rule.kind === "git_org" ? "Git org" : "Repository"}
          </Seal>
        </div>
        {canManage ? (
          <Popover
            look="icon"
            label={`More for ${slug}`}
            trigger={<IconMore size={16} />}
            options={[
              {
                key: "remove",
                name: "Remove",
                bad: true,
                choose: () => setRemoving(true),
              },
            ]}
          />
        ) : null}
      </div>
      <p>
        {rule.kind === "git_org"
          ? `Any local repository under ${slug} is automatically connected for members. Added ${formatDay(rule.createdAt, "long")}.`
          : `Local clones of ${slug} are automatically connected for members. Added ${formatDay(rule.createdAt, "long")}.`}
      </p>
      {removing ? (
        <RemoveRepoRuleConfirm
          org={org}
          rule={rule}
          onChanged={onChanged}
          onCancel={() => setRemoving(false)}
        />
      ) : null}
    </section>
  );
}

function RemoveRepoRuleConfirm({
  org,
  rule,
  onChanged,
  onCancel,
}: {
  org: Org;
  rule: OrgRepoRule;
  onChanged: (text: string) => void;
  onCancel: () => void;
}) {
  const client = useClient();
  const action = useAction();
  const slug = ruleSlug(rule);
  return (
    <Confirm
      danger
      title={`Remove ${slug}?`}
      busy={action.busy}
      problem={action.problem}
      label="Remove"
      onCancel={onCancel}
      onConfirm={() =>
        void action.run(
          async () => {
            await (
              await client("remove an allowed repository")
            ).removeOrgRepoRule(org.id, rule.id);
            onChanged(`Removed ${slug}`);
          },
          (error) => `${problemText(error)} It is still there.`,
        )
      }
    >
      <p>
        New clones matching {slug} will no longer automatically connect for{" "}
        {org.name}. Repositories already connected stay connected.
      </p>
    </Confirm>
  );
}

function RepoRequestRow({
  org,
  request,
  canDecide,
  canManage,
  onChanged,
}: {
  org: Org;
  request: OrgRepoRequest;
  canDecide: boolean;
  canManage: boolean;
  onChanged: (text: string) => void;
}) {
  const client = useClient();
  const action = useAction();
  const [pendingAction, setPendingAction] = useState<"approve" | "deny">();
  const requester = request.requestedBy ?? "A member";
  const when = relativeTime(request.createdAt);

  const decide = (kind: "approve" | "deny") => {
    setPendingAction(kind);
    void action.run(
      async () => {
        const api = await client(
          kind === "approve"
            ? "approve a repository request"
            : "deny a repository request",
        );
        if (kind === "approve") {
          await api.approveOrgRepoRequest(org.id, request.id);
          onChanged(`Approved ${request.target}`);
        } else {
          await api.denyOrgRepoRequest(org.id, request.id);
          onChanged(`Denied ${request.target}`);
        }
      },
      (error) => {
        setPendingAction(undefined);
        return `${problemText(error)} Nothing changed.`;
      },
    );
  };

  return (
    <div className="m-repo-req">
      <div className="m-repo-req-row">
        <div className="m-repo-req-main">
          <b>{request.target}</b>
          <small>
            {canManage
              ? `Requested by ${requester}, ${when}`
              : `Requested ${when}`}
          </small>
        </div>
        <div className="m-repo-req-actions">
          {canDecide ? (
            <>
              <Btn
                quiet
                small
                busy={action.busy && pendingAction === "deny"}
                disabled={action.busy}
                onClick={() => decide("deny")}
              >
                Deny
              </Btn>
              <Btn
                small
                busy={action.busy && pendingAction === "approve"}
                disabled={action.busy}
                onClick={() => decide("approve")}
              >
                Approve
              </Btn>
            </>
          ) : (
            <Seal tone="wait">Pending</Seal>
          )}
        </div>
      </div>
      <Problem>{action.problem}</Problem>
    </div>
  );
}
