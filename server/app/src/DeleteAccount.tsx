import type { Org } from "@sikemux/protocol";
import release from "@sikemux/protocol/release.json";
import { useAppAuth } from "./auth/context.tsx";
import {
  CONFIRM_WORD,
  confirmsDeletion,
  errorCode,
  orReverify,
} from "./shared/account/account";
import { formatDay } from "./shared/lib/format";
import {
  IconArrowLeft,
  IconClock,
  IconLaptop,
  IconPhone,
  IconUsers,
  IconWarning,
} from "@shared/ui/Icons";
import { useId, useState, type SubmitEvent } from "react";

import { api, problemText, signedInToken } from "./api.ts";
import { useClient } from "./client.ts";
import type { Load } from "./Devices.tsx";
import { orgPath } from "./navigation.ts";
import { useLoad } from "./orgs.ts";
import { useReverified } from "./Reverify.tsx";
import {
  Btn,
  btnClass,
  Field,
  Problem,
  Txt,
  type Follow,
} from "./kit/index.ts";
import { Foot, Gate, GateActions, GateFacts } from "./Frame.tsx";

const POLICY = "https://sikemux.com/delete-account";
const CONTACT = "contact@nodelike.com";

function count(n: number, one: string, many: string): string {
  return `${n} ${n === 1 ? one : many}`;
}

/** The orgs that have no other owner, and whether anyone else is in them. */
function useOwnedAlone(orgs: Org[]) {
  const client = useClient();
  const owned = orgs.filter((org) => org.role === "owner");
  return useLoad(
    async () => {
      const api = await client("see who else is in your orgs");
      const read = await Promise.all(
        owned.map(async (org) => ({
          org,
          members: (await api.listOrgMembers(org.id)).members,
        })),
      );
      return read
        .filter(
          ({ members }) =>
            members.filter((member) => member.role === "owner").length === 1,
        )
        .map(({ org, members }) => ({ org, shared: members.length > 1 }));
    },
    owned.map((org) => org.id).join(" "),
  );
}

/** Signed in: what deleting takes with it, and the one button that does it. */
export function DeleteAccount({
  restorableDays,
  load,
  orgs,
  follow,
  onBack,
  onDeleted,
}: {
  restorableDays: number | undefined;
  load: Load;
  orgs: Org[];
  follow: Follow;
  onBack: () => void;
  onDeleted: (deletesAt: string) => void;
}) {
  const { getToken } = useAppAuth();
  const [typed, setTyped] = useState("");
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string>();
  const fieldId = useId();

  const { run: deleteAccount, confirm } = useReverified(async () => {
    const token = await signedInToken(getToken, "delete your account", {
      fresh: true,
    });
    return orReverify(() => api(token).deleteAccount());
  });

  const alone = useOwnedAlone(orgs);
  const owned = alone.data ?? [];
  const handOver = owned.filter((each) => each.shared);
  const goes = owned.filter((each) => !each.shared);

  const submit = async (event: SubmitEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!confirmsDeletion(typed) || busy || !alone.data || handOver.length > 0)
      return;
    setBusy(true);
    setProblem(undefined);
    try {
      const deletion = await deleteAccount();
      onDeleted(deletion.deletesAt);
    } catch (error) {
      setBusy(false);
      if (errorCode(error) === "reverification_cancelled") return;
      setProblem(problemText(error));
    }
  };

  const devices = load.state === "loaded" ? load.devices : null;
  const hosts = devices?.filter((device) => device.role === "host") ?? [];
  const clients = devices?.filter((device) => device.role === "client") ?? [];

  return (
    <Gate
      title="Delete your account"
      lede={
        <>
          Changed your mind? Sign in again{" "}
          {restorableDays
            ? `within ${count(restorableDays, "day", "days")}`
            : "soon"}{" "}
          to restore it.
        </>
      }
      back={
        <Txt onClick={onBack}>
          <IconArrowLeft size={14} />
          Account
        </Txt>
      }
      foot={<Foot />}
      say={
        <>
          You may be asked to confirm it&rsquo;s you first.{" "}
          <a href={POLICY}>How deletion works</a>
        </>
      }
    >
      {confirm}
      <GateFacts
        items={[
          ...handOver.map(({ org }) => ({
            key: org.id,
            icon: <IconWarning size={16} />,
            title: `You're the only owner of ${org.name}`,
            detail: (
              <>
                <a href={orgPath(org.id)} onClick={follow(orgPath(org.id))}>
                  Make someone else an owner
                </a>{" "}
                before you delete your account.
              </>
            ),
          })),
          ...goes.map(({ org }) => ({
            key: org.id,
            icon: <IconUsers size={16} />,
            title: `${org.name} is erased too`,
            detail: "Nobody else is in it.",
          })),
          {
            key: "hosts",
            icon: <IconLaptop size={16} />,
            title: devices
              ? `${count(hosts.length, "host", "hosts")} ${hosts.length === 1 ? "is" : "are"} signed out`
              : "Hosts are signed out",
            detail: `The phones paired to them keep working.${
              hosts.length > 0
                ? ` ${hosts.map((device) => device.name).join(", ")}.`
                : ""
            }`,
          },
          {
            key: "clients",
            icon: <IconPhone size={16} />,
            title: devices
              ? `${count(clients.length, "client", "clients")} ${clients.length === 1 ? "is" : "are"} signed out and removed from every host`
              : "Clients are signed out and removed from every host",
            detail:
              clients.length > 0
                ? `${clients.map((device) => device.name).join(", ")}.`
                : undefined,
          },
          {
            key: "after",
            icon: <IconClock size={16} />,
            title: restorableDays
              ? `After ${count(restorableDays, "day", "days")}, everything is erased`
              : "Once it can no longer be restored, everything is erased",
            detail: `Sign-in, device keys and history; backups within ${release.account.backupDays} days after.`,
          },
        ]}
      />

      <form onSubmit={(e) => void submit(e)}>
        <label className="label" htmlFor={fieldId}>
          Type <b className="mono">{CONFIRM_WORD}</b> to confirm
        </label>
        <Field
          id={fieldId}
          value={typed}
          onChange={(event) => setTyped(event.target.value)}
          autoComplete="off"
          autoCapitalize="off"
          spellCheck={false}
          disabled={busy}
        />
        <Problem>{problem}</Problem>
        {alone.problem ? (
          <Problem>
            {alone.problem} We have to check who else owns your orgs first.{" "}
            <Txt onClick={alone.again}>Try again</Txt>
          </Problem>
        ) : null}
        <Btn
          bad
          type="submit"
          disabled={
            !confirmsDeletion(typed) || !alone.data || handOver.length > 0
          }
          busy={busy}
        >
          Delete account
        </Btn>
      </form>
    </Gate>
  );
}

/** Signed out: what this page is for, above the usual sign-in. */
export const DELETE_INTRO = {
  title: "Delete your Sikemux account",
  lede: (
    <>
      Sign in to delete it. Every device on the account is signed out, and
      phones are removed from every host. <a href={POLICY}>How it works</a>.
      Can&rsquo;t sign in? Email <a href={`mailto:${CONTACT}`}>{CONTACT}</a>.
    </>
  ),
};

export function AccountDeleted({ deletesAt }: { deletesAt?: string }) {
  return (
    <Gate
      title="Your account is deleted"
      lede={
        <>
          Every device on it is signed out. Changed your mind? Sign in again{" "}
          {deletesAt ? (
            <>
              before <b>{formatDay(deletesAt)}</b>
            </>
          ) : (
            "soon"
          )}{" "}
          to restore it. After that, your sign-in, device keys and the
          account&rsquo;s history are erased.
        </>
      }
      foot={<Foot />}
      say={
        <>
          Questions? Email <a href={`mailto:${CONTACT}`}>{CONTACT}</a>.
        </>
      }
    >
      <GateActions>
        <a className={btnClass({})} href="https://sikemux.com">
          Go to sikemux.com
        </a>
      </GateActions>
    </Gate>
  );
}
