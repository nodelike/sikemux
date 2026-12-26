import type { OrgPolicy } from "@sikemux/protocol";
import { IconCircleAlert, IconRefresh } from "@shared/ui/Icons";
import { useState } from "react";

import { problemText } from "./api.ts";
import { useClient } from "./client.ts";
import { slots, Slots, type OrgPart, type SlotPart } from "./extensions.tsx";
import { OrgNotice } from "./OrgNotice.tsx";
import { changeable, RULE_WORDS, runs, useLoad } from "./orgs.ts";
import { RepoApprovals, RepoSources } from "./Repos.tsx";
import {
  Btn,
  Card,
  EmptyState,
  Notice,
  Page,
  Row,
  Rows,
  Section,
  Segmented,
  SkeletonRows,
  Switch,
  useAction,
  useToast,
} from "./kit/index.ts";

const DAILY_QUESTIONS = { min: 1, max: 500 };

const RULES = (["every_member", "admins_approve"] as const).map((value) => ({
  value,
  name: RULE_WORDS[value],
}));

export function PolicyPage({
  onSettled,
  ...part
}: OrgPart & { onSettled: () => void }) {
  const { org, team, follow } = part;
  const editable = runs(org) && changeable(org, team);
  const Repos = slots.policyRepos;
  return (
    <Page
      narrow
      title="Policies & approvals"
      sub={
        runs(org)
          ? `What agents may do across ${org.name}, and what is waiting for you.`
          : `What agents may do across ${org.name}. Owners and admins can change this.`
      }
      notice={<OrgNotice org={org} team={team} follow={follow} />}
    >
      <Slots at="policyTop" {...part} editable={editable} />
      {Repos ? (
        <Repos {...part} editable={editable} />
      ) : (
        <OrgRepos {...part} editable={editable} onSettled={onSettled} />
      )}
      <Teammates {...part} editable={editable} />
      <Slots at="policyEnd" {...part} editable={editable} />
    </Page>
  );
}

function OrgRepos({
  org,
  editable,
  onSettled,
}: SlotPart & { onSettled: () => void }) {
  const client = useClient();
  const say = useToast();
  const repos = useLoad(async () => {
    const api = await client("see the org's repositories");
    const [sources, waiting] = await Promise.all([
      api.listOrgRepoRules(org.id),
      api.listOrgRepoRequests(org.id),
    ]);
    return { rules: sources.rules, requests: waiting.requests };
  }, `${org.id}:${org.role}`);
  const changed = (text: string) => {
    say(text);
    repos.again();
  };
  if (repos.problem)
    return (
      <Section label="Approved repository sources">
        <NotLoaded what="Repositories" again={repos.again}>
          {repos.problem}
        </NotLoaded>
      </Section>
    );
  return (
    <>
      <RepoApprovals
        org={org}
        requests={repos.data?.requests}
        manager={runs(org)}
        open={editable}
        onChanged={(text) => {
          changed(text);
          onSettled();
        }}
      />
      <RepoSources
        org={org}
        rules={repos.data?.rules}
        manager={runs(org)}
        editable={editable}
        onChanged={changed}
      />
    </>
  );
}

function NotLoaded({
  what,
  again,
  children,
}: {
  what: string;
  again: () => void;
  children: string;
}) {
  return (
    <Card>
      <EmptyState
        title={`${what} didn't load`}
        actions={
          <Btn small onClick={again}>
            <IconRefresh size={14} />
            Try again
          </Btn>
        }
      >
        {children}
      </EmptyState>
    </Card>
  );
}

function Teammates({ org, editable }: SlotPart) {
  const client = useClient();
  const say = useToast();
  const action = useAction();
  const [policy, setPolicy] = useState<OrgPolicy>();
  const [typed, setTyped] = useState<string>();
  const [unsaved, setUnsaved] = useState<{ next: OrgPolicy; said: string }>();
  const loaded = useLoad(
    async () => (await client("see the org's policy")).getOrgPolicy(org.id),
    org.role,
  );
  const shown = policy ?? loaded.data;

  if (loaded.problem)
    return (
      <Section label="Teammates">
        <NotLoaded what="These policies" again={loaded.again}>
          {loaded.problem}
        </NotLoaded>
      </Section>
    );
  if (!shown)
    return (
      <Section label="Teammates">
        <SkeletonRows rows={3} />
      </Section>
    );

  const change = (next: OrgPolicy, said: string) => {
    const before = shown;
    setPolicy(next);
    setUnsaved(undefined);
    void action.run(
      async () => {
        setPolicy(
          await (
            await client("change the org's policy")
          ).setOrgPolicy(org.id, next),
        );
        say(said);
      },
      (error) => {
        setPolicy(before);
        setUnsaved({ next, said });
        return problemText(error);
      },
    );
  };
  const saveQuestions = () => {
    if (typed === undefined) return;
    setTyped(undefined);
    const dailyQuestions = Number(typed);
    if (
      typed.trim() === "" ||
      !Number.isInteger(dailyQuestions) ||
      dailyQuestions < DAILY_QUESTIONS.min ||
      dailyQuestions > DAILY_QUESTIONS.max
    ) {
      say(
        `The daily limit must be a whole number from ${DAILY_QUESTIONS.min} to ${DAILY_QUESTIONS.max}.`,
      );
      return;
    }
    if (dailyQuestions !== shown.dailyQuestions)
      change({ ...shown, dailyQuestions }, `Daily limit: ${dailyQuestions}`);
  };

  return (
    <Section label="Teammates">
      {unsaved ? (
        <Notice
          icon={<IconCircleAlert size={16} />}
          tone="bad"
          title="That wasn't saved"
          actions={
            <Btn
              small
              busy={action.busy}
              onClick={() => change(unsaved.next, unsaved.said)}
            >
              Save again
            </Btn>
          }
        >
          {action.problem ?? "Nothing changed. Try again."}
        </Notice>
      ) : null}
      <Rows>
        <Row
          name="Agents can ask teammates' agents"
          detail={
            shown.asking
              ? "About tasks they share. A question goes to a teammate's agent before it goes to them."
              : "Questions go straight to teammates instead."
          }
          end={
            editable ? (
              <Switch
                label="Agents can ask teammates' agents"
                on={shown.asking}
                disabled={action.busy}
                onChange={(asking) =>
                  change(
                    { ...shown, asking },
                    `Agents can ask teammates' agents: ${asking ? "on" : "off"}`,
                  )
                }
              />
            ) : shown.asking ? (
              "On"
            ) : (
              "Off"
            )
          }
        />
        <Row
          name="Daily limit"
          detail={
            shown.asking
              ? `Questions each person's agents can ask, from ${DAILY_QUESTIONS.min} to ${DAILY_QUESTIONS.max}.`
              : "Counts once agents can ask teammates' agents."
          }
          end={
            editable ? (
              <span className="number">
                <input
                  className="field"
                  type="number"
                  inputMode="numeric"
                  min={DAILY_QUESTIONS.min}
                  max={DAILY_QUESTIONS.max}
                  aria-label="Questions a day"
                  value={typed ?? shown.dailyQuestions}
                  disabled={action.busy}
                  onChange={(event) => setTyped(event.target.value)}
                  onBlur={saveQuestions}
                  onKeyDown={(event) => {
                    if (event.key === "Enter") saveQuestions();
                    if (event.key === "Escape") setTyped(undefined);
                  }}
                />
                a day
              </span>
            ) : (
              `${shown.dailyQuestions} a day`
            )
          }
        />
        <Row
          wrap
          name="Who can add a rule"
          detail={
            shown.ruleAdding === "every_member"
              ? "Rules every agent in the org follows. New rules apply right away."
              : "Rules every agent in the org follows. A member's new rule waits for an owner or admin, who approves it in the Sikemux app."
          }
          end={
            editable ? (
              <Segmented
                label="Who can add a rule"
                options={RULES}
                value={shown.ruleAdding}
                disabled={action.busy}
                onChange={(ruleAdding) =>
                  change(
                    { ...shown, ruleAdding },
                    `Who can add a rule: ${RULE_WORDS[ruleAdding].toLowerCase()}`,
                  )
                }
              />
            ) : (
              RULE_WORDS[shown.ruleAdding]
            )
          }
        />
      </Rows>
    </Section>
  );
}
