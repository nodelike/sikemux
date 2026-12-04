import type { Org, OrgRepoRule, TeamAccess } from "@sikemux/protocol";
import { formatDay } from "@shared/lib/format";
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

export function ReposPage({ org, team }: { org: Org; team: TeamAccess }) {
  const client = useClient();
  const say = useToast();
  const loaded = useLoad(
    async () =>
      (await client("see your allowed repositories")).listOrgRepoRules(org.id),
    org.role,
  );
  const canManage = runs(org);
  const open = canManage && changeable(org, team);
  const ended = renewable(org, team);
  const scene = orgScene(org.id);
  const mark = iconMark("git");
  const rules = loaded.data?.rules;

  const changed = (text: string) => {
    say(text);
    loaded.again();
  };

  if (loaded.problem)
    return (
      <Page
        title="Repositories"
        lede="Git orgs and repos members can connect in one tap."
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
      lede="Git orgs and repos members can connect in one tap."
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
              ? "Add a Git org prefix (like bitbucket.org/acme or github.com/acme) or a single repository. Members see a 1-tap connect prompt on matching local repos; source code, local paths, tasks, and encrypted org rules never leave their hosts."
              : `Set by ${org.name}'s owners and admins. Matching local repos on your hosts appear in Settings -> Team for 1-tap connect; source code, local paths, tasks, and encrypted org rules never leave your host.`}
          </p>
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
                ? "Add a Git org prefix or repository slug so new members can connect matching local repos in one tap."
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
          ? `Any local repository under ${slug} is offered to members for 1-tap connect. Added ${formatDay(rule.createdAt, "long")}.`
          : `Local clones of ${slug} are offered to members for 1-tap connect. Added ${formatDay(rule.createdAt, "long")}.`}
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
        New clones matching {slug} will no longer be offered or auto-connected
        for {org.name}. Repositories already connected stay connected.
      </p>
    </Confirm>
  );
}
