import type {
  OrgInvite,
  OrgInviteCreated,
  OrgRole,
  OrgTeam,
} from "@sikemux/protocol";
import {
  IconClose,
  IconCopy,
  IconLink,
  IconMail,
  IconPlus,
  IconSend,
} from "@shared/ui/Icons";
import { useState } from "react";

import { problemText } from "./api.ts";
import { useClient } from "./client.ts";
import { roles, type GroupNotes, type SlotPart } from "./extensions.tsx";
import { inviteSlots, picked, type InviteAccess } from "./inviteAccess.ts";
import { maskEmail } from "./maskEmail.ts";
import { manages, ROLE_WORDS } from "./orgs.ts";
import { freeSeats } from "./Seats.tsx";
import { formatDay } from "./shared/lib/format";
import {
  ActionMenu,
  Badge,
  Btn,
  Choices,
  Confirm,
  CopyBox,
  DataTable,
  EmptyState,
  Field,
  Labelled,
  Modal,
  Problem,
  Segmented,
  Select,
  SkeletonTable,
  Td,
  Tile,
  Tr,
  useAction,
  useToast,
  Who,
  type Column,
} from "./kit/index.ts";

const cols = (opens: boolean): Column[] => [
  { name: "Invite", width: "minmax(0, 1.6fr)" },
  { name: "Role", width: "132px", from: "mid" },
  ...(opens
    ? [
        {
          name: "Groups & projects",
          width: "minmax(0, 1.2fr)",
          from: "mid",
        } as const,
      ]
    : []),
  { name: "Invited by", width: "minmax(0, 1fr)", from: "wide" },
  { name: "Expires", width: "80px" },
  { width: "32px" },
];

function expires(iso: string): string {
  const days = Math.ceil((Date.parse(iso) - Date.now()) / 86_400_000);
  if (!Number.isFinite(days)) return formatDay(iso, "short");
  return days <= 0 ? "Today" : days === 1 ? "Tomorrow" : `In ${days} days`;
}

const asRole = (role: OrgRole) =>
  `${/^[AO]/.test(ROLE_WORDS[role]) ? "an" : "a"} ${ROLE_WORDS[role].toLowerCase()}`;

export function InviteTable({
  part,
  groups,
  invites,
  fresh,
  links,
  open,
  onInvite,
  onChanged,
  onSent,
}: {
  part: SlotPart;
  groups?: OrgTeam[];
  /** Unset while loading. */
  invites?: OrgInvite[];
  /** The invite just made, lit for a moment. */
  fresh?: string;
  /** The links this page made, by invite. */
  links: Record<string, string>;
  /** Whether the org takes new people. */
  open: boolean;
  onInvite: () => void;
  onChanged: (text: string) => void;
  onSent: (sent: OrgInviteCreated) => void;
}) {
  const { inviteOpens: Opens } = inviteSlots();
  const [problem, setProblem] = useState<string>();
  if (!invites)
    return (
      <SkeletonTable
        label="Invites"
        cols={cols(Boolean(Opens))}
        tall
        rows={3}
        lead="squircle"
        under
        cells={[
          { shape: "pill", size: 62 },
          ...(Opens ? [{ size: 120 }] : []),
          { size: 96 },
          { size: 62 },
          null,
        ]}
      />
    );
  return (
    <>
      <Problem>{problem}</Problem>
      <DataTable
        label="Invites"
        cols={cols(Boolean(Opens))}
        tall={invites.length > 0}
      >
        {invites.length ? (
          invites.map((invite) => (
            <InviteRow
              key={invite.id}
              part={part}
              groups={groups}
              invite={invite}
              open={open}
              fresh={invite.id === fresh}
              link={links[invite.id]}
              onChanged={onChanged}
              onSent={onSent}
              onProblem={setProblem}
            />
          ))
        ) : (
          <EmptyState
            title="No open invites"
            actions={
              open && freeSeats(part.org) > 0 ? (
                <Btn small onClick={onInvite}>
                  <IconPlus size={14} />
                  Invite people
                </Btn>
              ) : undefined
            }
          >
            Invites wait here until someone joins with them.
          </EmptyState>
        )}
      </DataTable>
    </>
  );
}

function InviteRow({
  part,
  groups,
  invite,
  open,
  fresh,
  link,
  onChanged,
  onSent,
  onProblem,
}: {
  part: SlotPart;
  groups?: OrgTeam[];
  invite: OrgInvite;
  open: boolean;
  fresh: boolean;
  link?: string;
  onChanged: (text: string) => void;
  onSent: (sent: OrgInviteCreated) => void;
  onProblem: (text?: string) => void;
}) {
  const { org } = part;
  const client = useClient();
  const action = useAction();
  const say = useToast();
  const [revoking, setRevoking] = useState(false);
  const label = invite.email ? maskEmail(invite.email) : "Invite link";
  const sent = invite.sentAt ?? invite.createdAt;
  const { inviteOpens: Opens } = inviteSlots();
  const opens = Opens ? (
    <Opens {...part} groups={groups} invite={invite} at="row" />
  ) : null;

  const copy = (text: string) => {
    onProblem(undefined);
    navigator.clipboard.writeText(text).then(
      () => say("Link copied"),
      () => onProblem("Couldn't copy the link. Allow copying and try again."),
    );
  };
  const resend = () => {
    onProblem(undefined);
    void action.run(
      async () =>
        onSent(
          await (
            await client("resend an invite")
          ).resendOrgInvite(org.id, invite.id),
        ),
      (error) => {
        onProblem(`${problemText(error)} The invite they have still works.`);
        return "";
      },
    );
  };

  return (
    <Tr lit={fresh}>
      <Td>
        <Who
          lead={
            <Tile>
              {invite.email ? <IconMail size={15} /> : <IconLink size={15} />}
            </Tile>
          }
          name={<span className="cut">{label}</span>}
          detail={`${invite.sentAt ? "Sent" : "Made"} ${formatDay(sent, "short")}`}
          phone={
            <>
              {`${ROLE_WORDS[invite.role]}, ${invite.sentAt ? "sent" : "made"} ${formatDay(sent, "short")}`}
              {opens ? <span className="also">{opens}</span> : null}
            </>
          }
        />
      </Td>
      <Td from="mid">
        <Badge>{ROLE_WORDS[invite.role]}</Badge>
      </Td>
      {opens ? <Td from="mid">{opens}</Td> : null}
      <Td from="wide">
        <span className="cut">{invite.invitedBy ?? "Someone who left"}</span>
      </Td>
      <Td>{expires(invite.expiresAt)}</Td>
      <Td end>
        {manages(org.role, invite.role) ? (
          <ActionMenu
            label={`More for ${label}`}
            disabled={action.busy}
            options={[
              ...(link
                ? [
                    {
                      key: "copy",
                      name: "Copy link",
                      detail: "Until you leave this page",
                      icon: <IconCopy size={15} />,
                      choose: () => copy(link),
                    },
                  ]
                : []),
              ...(invite.email && open
                ? [
                    {
                      key: "resend",
                      name: "Resend",
                      detail: "Emails a new link",
                      icon: <IconSend size={15} />,
                      choose: resend,
                    },
                  ]
                : []),
              {
                key: "revoke",
                name: "Revoke",
                detail: "Frees its seat",
                icon: <IconClose size={15} />,
                bad: true,
                choose: () => {
                  action.clear();
                  setRevoking(true);
                },
              },
            ]}
          />
        ) : null}
        {revoking ? (
          <Confirm
            danger
            title={
              invite.email
                ? `Revoke the invite to ${label}?`
                : "Revoke this link?"
            }
            busy={action.busy}
            problem={action.problem}
            label="Revoke invite"
            onCancel={() => setRevoking(false)}
            onConfirm={() =>
              void action.run(
                async () => {
                  await (
                    await client("revoke an invite")
                  ).revokeOrgInvite(org.id, invite.id);
                  setRevoking(false);
                  onChanged("Invite revoked. Its seat is free.");
                },
                (error) => `${problemText(error)} The invite still works.`,
              )
            }
          >
            <p>Its link stops working, and the seat it holds is free again.</p>
          </Confirm>
        ) : null}
      </Td>
    </Tr>
  );
}

/** Makes an invite, then shows its link the one time the server gives it. */
export function InviteDialog({
  part,
  groups,
  notes,
  made,
  onMade,
  onAnother,
  onClose,
}: {
  part: SlotPart;
  /** Unset while loading. */
  groups?: OrgTeam[];
  notes: GroupNotes;
  made?: OrgInviteCreated;
  onMade: (created: OrgInviteCreated) => void;
  onAnother: () => void;
  onClose: () => void;
}) {
  const { org } = part;
  const client = useClient();
  const action = useAction();
  const { inviteAccess: Access, inviteOpens: Opens } = inviteSlots();
  const free = freeSeats(org);
  const offered = roles.filter(({ role }) => manages(org.role, role));
  const [mode, setMode] = useState<"email" | "link">("email");
  const [email, setEmail] = useState("");
  const [role, setRole] = useState<OrgRole>(
    offered.find((each) => ROLE_WORDS[each.role] === "Member")?.role ?? "user",
  );
  const [access, setAccess] = useState<InviteAccess>({});
  const address = email.trim();

  if (made) {
    const to = made.invite.email;
    const until = formatDay(made.invite.expiresAt, "long");
    return (
      <Modal
        title={to ? "Invite sent" : "Invite link"}
        onClose={onClose}
        foot={
          <>
            {free > 0 ? (
              <Btn
                quiet
                onClick={() => {
                  setEmail("");
                  setAccess({});
                  onAnother();
                }}
              >
                Invite someone else
              </Btn>
            ) : null}
            <Btn primary onClick={onClose}>
              Done
            </Btn>
          </>
        }
      >
        <p>
          {to
            ? `We emailed ${maskEmail(to)} a link to join ${org.name} as ${asRole(made.invite.role)}. You can also send it yourself.`
            : `Send this to the person you are inviting. They join ${org.name} as ${asRole(made.invite.role)}.`}
          {Opens ? (
            <>
              {" "}
              <Opens {...part} groups={groups} invite={made.invite} at="made" />
            </>
          ) : null}
        </p>
        <CopyBox lines={[{ text: made.link, copy: "Copy the invite link" }]} />
        <p className="hint">
          Copy it before you leave this page, which is the last that shows it.
          It works once, until {until}.
        </p>
      </Modal>
    );
  }

  const ready = mode === "link" || address !== "";
  return (
    <Modal
      title={`Invite people to ${org.name}`}
      busy={action.busy}
      onClose={onClose}
      onSubmit={() => {
        if (!ready) return;
        void action.run(
          async () =>
            onMade(
              await (
                await client(
                  mode === "email" ? "send an invite" : "make an invite link",
                )
              ).createOrgInvite(org.id, {
                role,
                ...(mode === "email" ? { email: address } : {}),
                ...picked(access),
              }),
            ),
          (error) =>
            `${problemText(error)} ${mode === "email" ? "No invite was sent." : "No link was made."}`,
        );
      }}
      foot={
        <>
          <span className="left">
            {free} {free === 1 ? "seat" : "seats"} left
          </span>
          <Btn quiet disabled={action.busy} onClick={onClose}>
            Cancel
          </Btn>
          <Btn primary type="submit" busy={action.busy} disabled={!ready}>
            {mode === "email" ? "Send invite" : "Create link"}
          </Btn>
        </>
      }
    >
      <Segmented
        label="How to invite them"
        value={mode}
        disabled={action.busy}
        onChange={(next) => {
          setMode(next);
          action.clear();
        }}
        options={[
          { value: "email", name: "Email" },
          { value: "link", name: "Link" },
        ]}
      />
      {mode === "email" ? (
        <Labelled name="Email">
          <Field
            type="email"
            placeholder="name@company.com"
            autoComplete="off"
            spellCheck={false}
            value={email}
            disabled={action.busy}
            onChange={(event) => {
              setEmail(event.target.value);
              action.clear();
            }}
          />
        </Labelled>
      ) : null}
      {Access ? (
        <>
          <Access
            {...part}
            groups={groups}
            notes={notes}
            role={role}
            value={access}
            disabled={action.busy}
            onChange={(next) => {
              setAccess(next);
              action.clear();
            }}
          />
          <div className="label beside">
            Org role
            <Select
              label="Org role"
              disabled={action.busy}
              options={offered.map((each) => ({
                key: each.role,
                name: ROLE_WORDS[each.role],
                detail: each.detail,
                chosen: each.role === role,
                choose: () => setRole(each.role),
              }))}
            />
          </div>
        </>
      ) : (
        <div className="label">
          Role
          <Choices
            label="Role"
            value={role}
            disabled={action.busy}
            onChange={setRole}
            options={offered.map((each) => ({
              value: each.role,
              name: ROLE_WORDS[each.role],
              detail: each.detail,
            }))}
          />
        </div>
      )}
      <p className="hint">
        {mode === "email"
          ? "We email them a link that works once. It holds a seat for 7 days."
          : "You send the link yourself. It works once, and holds a seat for 7 days."}
      </p>
      <Problem>{action.problem}</Problem>
    </Modal>
  );
}
