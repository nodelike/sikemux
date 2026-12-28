import type { Org, OrgDomain, OrgDomainJoining } from "@sikemux/protocol";
import {
  IconGlobe,
  IconPlus,
  IconRefresh,
  IconTrash,
  IconUpload,
} from "@shared/ui/Icons";
import { useRef, useState, type DragEvent } from "react";

import { problemText } from "./api.ts";
import { useAppAuth } from "./auth/context.tsx";
import { OrgAvatar } from "./Avatar.tsx";
import { useClient } from "./client.ts";
import { useSettingsTabs, type OrgPart } from "./extensions.tsx";
import { withTabs } from "./ExtraTabs.tsx";
import { LeaveOrg } from "./LeaveOrg.tsx";
import { fitLogo, LOGO_TYPES, sendLogo, useLogo } from "./logos.ts";
import { OrgNotice } from "./OrgNotice.tsx";
import { orgPath } from "./navigation.ts";
import { changeable, frozen, JOINING_WORDS, runs, useLoad } from "./orgs.ts";
import {
  ActionMenu,
  Btn,
  Card,
  Choices,
  Confirm,
  CopyBox,
  EmptyState,
  Field,
  Labelled,
  Modal,
  Page,
  Problem,
  Row,
  Rows,
  Section,
  Select,
  SkeletonRows,
  StatusPill,
  Tile,
  useAction,
  useToast,
  type Follow,
} from "./kit/index.ts";
import { formatDay } from "./shared/lib/format";

const NAME_LENGTH = 64;
const LOGO_BYTES = 1_000_000;

const JOINING: { value: OrgDomainJoining; name: string; detail: string }[] = [
  {
    value: "offered",
    name: JOINING_WORDS.offered,
    detail: "People are asked to join when they sign in, as a member.",
  },
  {
    value: "open",
    name: JOINING_WORDS.open,
    detail: "People join on a free seat, as a member.",
  },
];

export function SettingsPage({
  reload,
  onLeft,
  ...part
}: OrgPart & {
  reload: () => Promise<void>;
  onLeft: () => Promise<void>;
}) {
  const { org, team, follow, access } = part;
  const editable = runs(org) && changeable(org, team);
  const { provider } = useAppAuth();
  const domains = provider !== "oidc";
  const selfHosted = provider === "oidc" || Boolean(access.plan);
  const { tabs, body } = withTabs({
    label: "Settings",
    home: { to: orgPath(org.id, "settings"), name: "General" },
    extra: useSettingsTabs({ ...part, editable }),
    at: part.under[0],
    follow,
  });
  return (
    <Page
      narrow
      tabs={tabs}
      title="Settings"
      sub={
        runs(org)
          ? tabs
            ? `How ${org.name} is named, and what it connects to.`
            : `How ${org.name} is named and joined.`
          : "Set by its owners and admins."
      }
      notice={
        runs(org) ? (
          <OrgNotice org={org} team={team} follow={follow} />
        ) : undefined
      }
    >
      {body ?? (
        <>
          <Identity
            org={org}
            editable={editable}
            selfHosted={selfHosted}
            reload={reload}
          />
          {runs(org) && domains ? <Domains org={org} open={editable} /> : null}
          <DangerZone
            org={org}
            access={access}
            follow={follow}
            onLeft={onLeft}
          />
        </>
      )}
    </Page>
  );
}

function Identity({
  org,
  editable,
  selfHosted,
  reload,
}: {
  org: Org;
  editable: boolean;
  selfHosted: boolean;
  reload: () => Promise<void>;
}) {
  const client = useClient();
  const { getToken } = useAppAuth();
  const say = useToast();
  const action = useAction();
  const [naming, setNaming] = useState(false);
  const [over, setOver] = useState(false);
  const chooser = useRef<HTMLInputElement>(null);
  const logo = useLogo(org);
  const was = logo?.state === "ready" ? logo.picture : undefined;

  const send = async (picture: Blob) => {
    await sendLogo(org.id, picture, getToken);
    await reload();
  };
  const remove = async () => {
    await (await client("remove the org's logo")).removeOrgLogo(org.id);
    await reload();
  };
  const choose = (file: File | undefined) => {
    if (!file || action.busy) return;
    void action.run(async () => {
      if (!LOGO_TYPES.includes(file.type))
        throw new Error("It has to be a PNG, JPG or WebP.");
      if (file.size > LOGO_BYTES)
        throw new Error(`It's ${sizeOf(file.size)}. Choose one up to 1 MB.`);
      await send(await fitLogo(file));
      say(
        org.logo ? "Logo replaced" : "Logo added",
        was ? () => send(was) : org.logo ? undefined : remove,
      );
    }, problemText);
  };
  const takeAway = () =>
    void action.run(async () => {
      await remove();
      say("Logo removed", was && (() => send(was)));
    }, problemText);

  const drop = editable
    ? {
        onDragOver: (event: DragEvent) => {
          if (!event.dataTransfer.types.includes("Files")) return;
          event.preventDefault();
          setOver(true);
        },
        onDragLeave: (event: DragEvent) => {
          if (!event.currentTarget.contains(event.relatedTarget as Node | null))
            setOver(false);
        },
        onDrop: (event: DragEvent) => {
          event.preventDefault();
          setOver(false);
          choose(event.dataTransfer.files[0]);
        },
      }
    : {};

  return (
    <Section
      label="Name & logo"
      className={over ? "dropping" : undefined}
      {...drop}
    >
      <Rows>
        <Row
          name={over ? "Drop it to use it" : "Logo"}
          detail={
            editable
              ? "PNG, JPG or WebP, up to 1 MB. Choose one or drop it here."
              : undefined
          }
          end={
            <>
              <OrgAvatar org={org} size={36} />
              {editable ? (
                <>
                  <input
                    ref={chooser}
                    type="file"
                    accept={LOGO_TYPES.join(",")}
                    hidden
                    onChange={(event) => {
                      choose(event.target.files?.[0]);
                      event.target.value = "";
                    }}
                  />
                  {org.logo ? (
                    <Btn small quiet disabled={action.busy} onClick={takeAway}>
                      Remove
                    </Btn>
                  ) : null}
                  <Btn
                    small
                    busy={action.busy}
                    onClick={() => chooser.current?.click()}
                  >
                    <IconUpload size={14} />
                    {org.logo ? "Change" : "Upload"}
                  </Btn>
                </>
              ) : null}
            </>
          }
        >
          {action.problem ? <Problem>{action.problem}</Problem> : null}
        </Row>
        <Row
          name="Name"
          detail={
            editable
              ? selfHosted
                ? "On invites and shared work."
                : "On invites, shared work and bills."
              : undefined
          }
          end={
            <>
              <span className="cut">{org.name}</span>
              {editable ? (
                <Btn small onClick={() => setNaming(true)}>
                  Rename
                </Btn>
              ) : null}
            </>
          }
        />
      </Rows>
      {naming ? (
        <Rename
          org={org}
          onRenamed={async (name) => {
            await reload();
            setNaming(false);
            say(`Now called ${name}`);
          }}
          onClose={() => setNaming(false)}
        />
      ) : null}
    </Section>
  );
}

function Rename({
  org,
  onRenamed,
  onClose,
}: {
  org: Org;
  onRenamed: (name: string) => Promise<void>;
  onClose: () => void;
}) {
  const client = useClient();
  const action = useAction();
  const [typed, setTyped] = useState(org.name);
  const name = typed.trim();
  return (
    <Modal
      id="rename-org"
      title="Rename org"
      busy={action.busy}
      onClose={onClose}
      onSubmit={() => {
        if (!name || name === org.name) return;
        void action.run(async () => {
          await (await client("rename the org")).renameOrg(org.id, { name });
          await onRenamed(name);
        }, problemText);
      }}
      foot={
        <>
          <Btn quiet onClick={onClose} disabled={action.busy}>
            Cancel
          </Btn>
          <Btn
            primary
            type="submit"
            busy={action.busy}
            disabled={!name || name === org.name}
          >
            Save
          </Btn>
        </>
      }
    >
      <Labelled name="Name">
        <Field
          autoFocus
          autoComplete="off"
          maxLength={NAME_LENGTH}
          value={typed}
          disabled={action.busy}
          onChange={(event) => setTyped(event.target.value)}
        />
      </Labelled>
      <Problem>{action.problem}</Problem>
    </Modal>
  );
}

function Domains({ org, open }: { org: Org; open: boolean }) {
  const client = useClient();
  const say = useToast();
  const [adding, setAdding] = useState(false);
  const loaded = useLoad(
    async () => (await client("see your domains")).listOrgDomains(org.id),
    org.role,
  );
  const domains = loaded.data?.domains;
  const changed = (text: string) => {
    say(text);
    loaded.again();
  };
  const add = (
    <Btn small onClick={() => setAdding(true)}>
      <IconPlus size={14} />
      Add domain
    </Btn>
  );
  return (
    <Section
      label="Domains"
      count={domains?.length || undefined}
      aside={open && domains?.length ? add : undefined}
    >
      {loaded.problem ? (
        <Card>
          <EmptyState
            title="Domains didn't load"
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
      ) : !domains ? (
        <SkeletonRows rows={1} lead="squircle" />
      ) : domains.length === 0 ? (
        <Card>
          <EmptyState title="No domains" actions={open ? add : undefined}>
            Add one, and people with an address there can find this org.
          </EmptyState>
        </Card>
      ) : (
        <Rows>
          {domains.map((domain) => (
            <DomainRow
              key={domain.id}
              org={org}
              domain={domain}
              open={open}
              onChanged={changed}
            />
          ))}
        </Rows>
      )}
      {adding ? (
        <AddDomain
          org={org}
          onAdded={(text) => {
            setAdding(false);
            changed(text);
          }}
          onClose={() => setAdding(false)}
        />
      ) : null}
    </Section>
  );
}

function DomainRow({
  org,
  domain,
  open,
  onChanged,
}: {
  org: Org;
  domain: OrgDomain;
  open: boolean;
  onChanged: (text: string) => void;
}) {
  const client = useClient();
  const action = useAction();
  const [missing, setMissing] = useState(false);
  const [removing, setRemoving] = useState(false);
  const verified = domain.verifiedAt !== null;
  const since = domain.verifiedAt
    ? ` Verified ${formatDay(domain.verifiedAt, "short").replaceAll(" ", "\u00a0")}.`
    : "";

  const setJoining = (joining: OrgDomainJoining) => {
    if (joining === domain.joining) return;
    void action.run(
      async () => {
        await (
          await client("change how people join")
        ).setOrgDomainJoining(org.id, domain.id, { joining });
        onChanged(`${domain.domain}: ${JOINING_WORDS[joining].toLowerCase()}`);
      },
      (error) => `${problemText(error)} It is unchanged.`,
    );
  };
  const verify = () => {
    setMissing(false);
    void action.run(
      async () => {
        await (
          await client("verify a domain")
        ).verifyOrgDomain(org.id, domain.id);
        onChanged(`${domain.domain} is verified`);
      },
      (error) => {
        setMissing(true);
        return problemText(error);
      },
    );
  };

  return (
    <Row
      wrap
      lead={
        <Tile>
          <IconGlobe size={16} />
        </Tile>
      }
      name={
        <>
          {domain.domain}
          {verified ? null : (
            <StatusPill tone={missing ? "bad" : "wait"}>
              {missing ? "No record yet" : "Waiting for DNS record"}
            </StatusPill>
          )}
        </>
      }
      detail={
        verified
          ? domain.joining === "open"
            ? `Anyone with a ${domain.domain} address joins on a free seat, as a member.${since}`
            : `People with a ${domain.domain} address are asked to join when they sign in, as a member.${since}`
          : "Nobody can join through it yet."
      }
      end={
        <>
          {!verified ? (
            open ? (
              <Btn small busy={action.busy} onClick={verify}>
                {missing ? "Check again" : "Verify"}
              </Btn>
            ) : null
          ) : open ? (
            <Select
              label={`How people join through ${domain.domain}`}
              disabled={action.busy}
              options={JOINING.map(({ value, name, detail }) => ({
                key: value,
                name,
                detail,
                chosen: value === domain.joining,
                choose: () => setJoining(value),
              }))}
            />
          ) : (
            JOINING_WORDS[domain.joining]
          )}
          <ActionMenu
            label={`More for ${domain.domain}`}
            options={[
              {
                key: "remove",
                name: "Remove domain",
                icon: <IconTrash size={15} />,
                bad: true,
                choose: () => setRemoving(true),
              },
            ]}
          />
        </>
      }
    >
      {verified ? (
        action.problem ? (
          <Problem>{action.problem}</Problem>
        ) : null
      ) : (
        <>
          <p className="dt">
            Add this TXT record at your DNS provider, then verify it. It can
            take up to an hour to show.
          </p>
          <CopyBox
            lines={[
              {
                name: "Name",
                text: domain.record.name,
                copy: "Copy the record's name",
              },
              {
                name: "Value",
                text: domain.record.value,
                copy: "Copy the record's value",
              },
            ]}
          />
          <Problem>{action.problem}</Problem>
        </>
      )}
      {removing ? (
        <RemoveDomain
          org={org}
          domain={domain}
          onRemoved={(text) => {
            setRemoving(false);
            onChanged(text);
          }}
          onCancel={() => setRemoving(false)}
        />
      ) : null}
    </Row>
  );
}

function AddDomain({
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
  const [typed, setTyped] = useState("");
  const [joining, setJoining] = useState<OrgDomainJoining>("offered");
  const domain = typed.trim();
  return (
    <Modal
      id="add-domain"
      title="Add a domain"
      busy={action.busy}
      onClose={onClose}
      onSubmit={() => {
        if (!domain) return;
        void action.run(
          async () => {
            const added = await (
              await client("add a domain")
            ).addOrgDomain(org.id, { domain, joining });
            onAdded(`Added ${added.domain}. Put its TXT record in DNS next.`);
          },
          (error) => `${problemText(error)} No domain was added.`,
        );
      }}
      foot={
        <>
          <Btn quiet onClick={onClose} disabled={action.busy}>
            Cancel
          </Btn>
          <Btn primary type="submit" busy={action.busy} disabled={!domain}>
            Add domain
          </Btn>
        </>
      }
    >
      <Labelled name="Domain">
        <Field
          autoFocus
          autoCapitalize="none"
          autoCorrect="off"
          spellCheck={false}
          placeholder="yourcompany.com"
          maxLength={253}
          value={typed}
          disabled={action.busy}
          onChange={(event) => setTyped(event.target.value)}
        />
      </Labelled>
      <p className="hint">
        Next you add a TXT record at your DNS provider, to show it's yours.
      </p>
      <Choices
        label="How people with an address there join"
        options={JOINING}
        value={joining}
        disabled={action.busy}
        onChange={setJoining}
      />
      <Problem>{action.problem}</Problem>
    </Modal>
  );
}

function RemoveDomain({
  org,
  domain,
  onRemoved,
  onCancel,
}: {
  org: Org;
  domain: OrgDomain;
  onRemoved: (text: string) => void;
  onCancel: () => void;
}) {
  const client = useClient();
  const action = useAction();
  return (
    <Confirm
      id="remove-domain"
      danger
      title={`Remove ${domain.domain}?`}
      busy={action.busy}
      problem={action.problem}
      label="Remove domain"
      onCancel={onCancel}
      onConfirm={() =>
        void action.run(
          async () => {
            await (
              await client("remove a domain")
            ).removeOrgDomain(org.id, domain.id);
            onRemoved(`Removed ${domain.domain}`);
          },
          (error) => `${problemText(error)} It is still there.`,
        )
      }
    >
      <p>
        Nobody else can join {org.name} through it. Everyone who already did
        stays in.
      </p>
    </Confirm>
  );
}

function DangerZone({
  org,
  access,
  follow,
  onLeft,
}: {
  org: Org;
  access: OrgPart["access"];
  follow: Follow;
  onLeft: () => Promise<void>;
}) {
  const client = useClient();
  const [asking, setAsking] = useState<"leave" | "delete">();
  const owner = org.role === "owner";
  const owners = useLoad(
    async () =>
      owner
        ? (
            await (await client("see the org's people")).listOrgMembers(org.id)
          ).members.filter((member) => member.role === "owner").length
        : undefined,
    org.role,
  );
  const alone = owners.data === 1;
  const selfHosted = useAppAuth().provider === "oidc" || Boolean(access.plan);
  const paidFor = !selfHosted && !org.preview && !frozen(org);
  const billing = orgPath(org.id, "billing");
  return (
    <Section label="Danger zone">
      <Rows>
        <Row
          wrap
          name={`Leave ${org.name}`}
          detail={
            alone
              ? "You're the only owner. Make someone else an owner before you leave."
              : "You give up your seat, and need a new invite to come back."
          }
          end={
            <Btn
              bad
              disabled={alone || (owner && !owners.data && !owners.problem)}
              onClick={() => setAsking("leave")}
            >
              Leave org
            </Btn>
          }
        />
        {owner ? (
          <Row
            wrap
            name={`Delete ${org.name}`}
            detail={
              paidFor ? (
                <>
                  Its{" "}
                  <a href={billing} onClick={follow(billing)}>
                    Team plan
                  </a>{" "}
                  has to end first.
                </>
              ) : (
                "Erases the org and its vault for everyone. People keep their own hosts and accounts."
              )
            }
            end={
              <Btn bad disabled={paidFor} onClick={() => setAsking("delete")}>
                Delete org
              </Btn>
            }
          />
        ) : null}
      </Rows>
      {asking === "leave" ? (
        <LeaveOrg
          org={org}
          onCancel={() => setAsking(undefined)}
          onLeft={onLeft}
        />
      ) : asking === "delete" ? (
        <DeleteOrg
          org={org}
          onClose={() => setAsking(undefined)}
          onDeleted={onLeft}
        />
      ) : null}
    </Section>
  );
}

function DeleteOrg({
  org,
  onClose,
  onDeleted,
}: {
  org: Org;
  onClose: () => void;
  onDeleted: () => Promise<void>;
}) {
  const client = useClient();
  const say = useToast();
  const action = useAction();
  const [typed, setTyped] = useState("");
  const matches = typed.trim() === org.name;
  return (
    <Modal
      id="delete-org"
      title={`Delete ${org.name}?`}
      busy={action.busy}
      onClose={onClose}
      onSubmit={() => {
        if (!matches) return;
        void action.run(
          async () => {
            await (await client("delete the org")).deleteOrg(org.id);
            say(`Deleted ${org.name}`);
            await onDeleted();
          },
          (error) => `${problemText(error)} It is still there.`,
        );
      }}
      foot={
        <>
          <Btn quiet onClick={onClose} disabled={action.busy}>
            Cancel
          </Btn>
          <Btn primary bad type="submit" busy={action.busy} disabled={!matches}>
            Delete org
          </Btn>
        </>
      }
    >
      <p>
        This erases the org and its vault for everyone in it. It can't be
        undone.
      </p>
      <Labelled name={`Type ${org.name} to confirm`}>
        <Field
          autoFocus
          autoComplete="off"
          value={typed}
          disabled={action.busy}
          onChange={(event) => setTyped(event.target.value)}
        />
      </Labelled>
      <Problem>{action.problem}</Problem>
    </Modal>
  );
}

function sizeOf(bytes: number): string {
  const size = bytes / 1_000_000;
  return `${size < 10 ? (Math.ceil(size * 10) / 10).toString() : Math.round(size)} MB`;
}
