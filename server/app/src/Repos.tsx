import type { Org, OrgRepoRequest, OrgRepoRule } from "@sikemux/protocol";
import { IconGit, IconPlus, IconTrash } from "@shared/ui/Icons";
import { useState } from "react";

import { problemText } from "./api.ts";
import { useClient } from "./client.ts";
import { PluginMark } from "./PluginMark.tsx";
import { formatAgo, formatDay } from "./shared/lib/format";
import {
  Btn,
  Card,
  Confirm,
  EmptyState,
  Field,
  Labelled,
  Modal,
  Problem,
  Row,
  Rows,
  Section,
  SkeletonRows,
  StatusPill,
  Tile,
  useAction,
} from "./kit/index.ts";

const FORGES: Record<string, string> = {
  "github.com": "github",
  "bitbucket.org": "bitbucket",
  "gitlab.com": "gitlab",
};

function ForgeTile({ host }: { host: string }) {
  return (
    <Tile>
      <PluginMark
        plugin={FORGES[host] ?? ""}
        size={16}
        fallback={<IconGit size={16} />}
      />
    </Tile>
  );
}

export const slugOf = (rule: OrgRepoRule) =>
  [rule.host, rule.owner, rule.repo].filter(Boolean).join("/");

/** What waits for an owner or admin, or what a member asked for. */
export function RepoApprovals({
  org,
  requests,
  manager,
  open,
  onChanged,
}: {
  org: Org;
  /** Unset while loading. */
  requests?: OrgRepoRequest[];
  manager: boolean;
  /** Whether they can be settled now. */
  open: boolean;
  onChanged: (text: string) => void;
}) {
  if (!manager && !requests?.length) return null;
  return (
    <Section
      label={manager ? "Pending approvals" : "Your requests"}
      count={requests?.length || undefined}
    >
      {!requests ? (
        <SkeletonRows rows={1} lead="squircle" />
      ) : requests.length === 0 ? (
        <Card>
          <EmptyState title="Nothing waiting">
            Requests to connect other repositories show up here.
          </EmptyState>
        </Card>
      ) : (
        <Rows>
          {requests.map((request) => (
            <RequestRow
              key={request.id}
              org={org}
              request={request}
              manager={manager}
              open={open}
              onChanged={onChanged}
            />
          ))}
        </Rows>
      )}
    </Section>
  );
}

export function RequestRow({
  org,
  request,
  manager,
  open,
  onChanged,
}: {
  org: Org;
  request: OrgRepoRequest;
  manager: boolean;
  open: boolean;
  onChanged: (text: string) => void;
}) {
  const client = useClient();
  const action = useAction();
  const [settling, setSettling] = useState<"approve" | "reject">();
  const [host = "", ...path] = request.target.split("/");
  const name = path.join("/") || host;
  const settle = (how: "approve" | "reject") => {
    setSettling(how);
    void action.run(
      async () => {
        const api = await client(`${how} a repository request`);
        if (how === "approve")
          await api.approveOrgRepoRequest(org.id, request.id);
        else await api.denyOrgRepoRequest(org.id, request.id);
        onChanged(`${how === "approve" ? "Approved" : "Rejected"} ${name}`);
      },
      (error) => `${problemText(error)} Nothing changed.`,
    );
  };
  const when = formatAgo(request.createdAt);
  return (
    <Row
      wrap
      lead={<ForgeTile host={host} />}
      name={name}
      detail={
        manager
          ? `${request.requestedBy ?? "A member"} asked to connect it from ${host}, ${when}.`
          : `You asked to connect it from ${host}, ${when}.`
      }
      end={
        manager && open ? (
          <>
            <Btn
              small
              quiet
              busy={action.busy && settling === "reject"}
              disabled={action.busy}
              onClick={() => settle("reject")}
            >
              Reject
            </Btn>
            <Btn
              small
              busy={action.busy && settling === "approve"}
              disabled={action.busy}
              onClick={() => settle("approve")}
            >
              Approve
            </Btn>
          </>
        ) : (
          <StatusPill tone="wait">Pending</StatusPill>
        )
      }
    >
      {action.problem ? <Problem>{action.problem}</Problem> : null}
    </Row>
  );
}

export type FixedSource = { host: string; name: string; detail: string };

const NO_SOURCES: FixedSource[] = [];

/** Where repositories may come from without anyone approving them. */
export function RepoSources({
  org,
  rules,
  also = NO_SOURCES,
  manager,
  editable,
  onChanged,
}: {
  org: Org;
  /** Unset while loading. */
  rules?: OrgRepoRule[];
  /** Sources an edition's own settings add, which can't be removed here. */
  also?: FixedSource[];
  /** Whether they are an owner or admin, who can remove one even while the org is frozen. */
  manager: boolean;
  /** Whether one can be added now. */
  editable: boolean;
  onChanged: (text: string) => void;
}) {
  const [adding, setAdding] = useState(false);
  const [removing, setRemoving] = useState<OrgRepoRule>();
  const add = () => setAdding(true);
  const total = rules ? rules.length + also.length : 0;
  return (
    <Section
      label="Approved repository sources"
      count={total || undefined}
      aside={
        editable && total ? (
          <Btn small onClick={add}>
            <IconPlus size={14} />
            Add source
          </Btn>
        ) : undefined
      }
      foot={
        total
          ? "Repositories from these connect right away. Any others wait for an admin. Source code and local paths never leave anyone's hosts."
          : undefined
      }
    >
      {!rules ? (
        <SkeletonRows rows={2} lead="squircle" />
      ) : total === 0 ? (
        <Card>
          <EmptyState
            title="Any repository can be connected"
            actions={
              editable ? (
                <Btn small onClick={add}>
                  <IconPlus size={14} />
                  Add source
                </Btn>
              ) : undefined
            }
          >
            {editable
              ? "Add a source, and repositories from anywhere else wait for an admin."
              : "Owners and admins can limit where repositories come from."}
          </EmptyState>
        </Card>
      ) : (
        <Rows>
          {rules.map((rule) => (
            <Row
              key={rule.id}
              lead={<ForgeTile host={rule.host} />}
              name={slugOf(rule)}
              detail={`${rule.kind === "git_org" ? "Every repository in this org" : "Only this repository"}. Added ${formatDay(rule.createdAt, "short")}.`}
              end={
                manager ? (
                  <button
                    type="button"
                    className="icon-btn"
                    aria-label={`Remove ${slugOf(rule)}`}
                    onClick={() => setRemoving(rule)}
                  >
                    <IconTrash size={15} />
                  </button>
                ) : undefined
              }
            />
          ))}
          {also.map(({ host, name, detail }) => (
            <Row
              key={`${name} ${detail}`}
              lead={<ForgeTile host={host} />}
              name={name}
              detail={detail}
            />
          ))}
        </Rows>
      )}
      {adding ? (
        <AddSource
          org={org}
          onAdded={(text) => {
            setAdding(false);
            onChanged(text);
          }}
          onClose={() => setAdding(false)}
        />
      ) : null}
      {removing ? (
        <RemoveSource
          org={org}
          rule={removing}
          last={total === 1}
          onRemoved={(text) => {
            setRemoving(undefined);
            onChanged(text);
          }}
          onCancel={() => setRemoving(undefined)}
        />
      ) : null}
    </Section>
  );
}

export function AddSource({
  org,
  onAdded,
  onClose,
}: {
  org: Org;
  onAdded: (text: string) => void;
  onClose: () => void;
}) {
  const client = useClient();
  const action = useAction();
  const [target, setTarget] = useState("");
  const wanted = target.trim();
  return (
    <Modal
      id="add-source"
      title="Add an approved source"
      busy={action.busy}
      onClose={onClose}
      onSubmit={() => {
        if (!wanted) return;
        void action.run(
          async () => {
            const added = await (
              await client("add an approved source")
            ).addOrgRepoRule(org.id, { target: wanted });
            onAdded(`Added ${slugOf(added)}`);
          },
          (error) => `${problemText(error)} Nothing was added.`,
        );
      }}
      foot={
        <>
          <Btn quiet onClick={onClose} disabled={action.busy}>
            Cancel
          </Btn>
          <Btn primary type="submit" busy={action.busy} disabled={!wanted}>
            Add source
          </Btn>
        </>
      }
    >
      <Labelled name="Repository or Git org">
        <Field
          autoFocus
          autoCapitalize="none"
          autoCorrect="off"
          spellCheck={false}
          placeholder="github.com/acme or bitbucket.org/acme/web"
          maxLength={512}
          value={target}
          disabled={action.busy}
          onChange={(event) => setTarget(event.target.value)}
        />
      </Labelled>
      <p className="hint">
        A Git org approves every repository in it. Once there is a source,
        repositories from anywhere else wait for an admin.
      </p>
      <Problem>{action.problem}</Problem>
    </Modal>
  );
}

export function RemoveSource({
  org,
  rule,
  last,
  onRemoved,
  onCancel,
}: {
  org: Org;
  rule: OrgRepoRule;
  last: boolean;
  onRemoved: (text: string) => void;
  onCancel: () => void;
}) {
  const client = useClient();
  const action = useAction();
  const slug = slugOf(rule);
  return (
    <Confirm
      id="remove-source"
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
              await client("remove an approved source")
            ).removeOrgRepoRule(org.id, rule.id);
            onRemoved(`Removed ${slug}`);
          },
          (error) => `${problemText(error)} It is still there.`,
        )
      }
    >
      <p>
        {last
          ? "It is the last source, so any repository can be connected again."
          : rule.kind === "git_org"
            ? "New repositories from it wait for an admin."
            : "Connecting it again waits for an admin."}{" "}
        Repositories already connected stay connected.
      </p>
    </Confirm>
  );
}
