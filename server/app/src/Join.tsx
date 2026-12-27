import { useAppAuth, useAppUser, useAuthConfig } from "./auth/context.tsx";
import type { Org } from "@sikemux/protocol";
import { ApiProblem, connectApi } from "./shared/account/api";
import { IconArrowLeft } from "@shared/ui/Icons";
import { type MouseEvent, useEffect, useEffectEvent, useState } from "react";

import { useSignInWays } from "./AccountPage.tsx";
import { problemText } from "./api.ts";
import { Avatar } from "./Avatar.tsx";
import { useClient } from "./client.ts";
import { config } from "./config.ts";
import { Gate, GateActions, GateWho, Loading } from "./Frame.tsx";
import { buildJoinDeepLink } from "./joinLink.ts";
import { loadLogos } from "./logos.ts";
import { HOSTS, JOIN } from "./navigation.ts";
import { ROLE_WORDS } from "./orgs.ts";
import { Btn, btnClass, Problem, Txt, useAction } from "./kit/index.ts";

type Follow = (to: string) => (event: MouseEvent<HTMLAnchorElement>) => void;

type InvitePreview =
  | { state: "unknown" }
  | { state: "ready"; orgName: string }
  | { state: "gone" };

function useInvitePreview(token: string) {
  const [preview, setPreview] = useState<InvitePreview>({ state: "unknown" });

  useEffect(() => {
    if (!token) return;
    let current = true;
    connectApi({
      url: config.apiUrl,
      offline: "Can't reach Sikemux.",
    })
      .previewOrgInvite({ token })
      .then(
        ({ orgName }) => {
          if (!current) return;
          setPreview(orgName ? { state: "ready", orgName } : { state: "gone" });
        },
        () => undefined,
      );
    return () => {
      current = false;
    };
  }, [token]);

  return { preview, markGone: () => setPreview({ state: "gone" }) };
}

export function JoinPage({
  canPaste,
  follow,
  onHome,
  onJoined,
}: {
  /** Whether someone without a link may paste one; unknown while the account loads. */
  canPaste?: boolean;
  follow: Follow;
  onHome: () => void;
  onJoined: (orgId: string) => Promise<void>;
}) {
  const client = useClient();
  const { apiOrigin } = useAuthConfig();
  const { getToken, signOut } = useAppAuth();
  const { user } = useAppUser();
  const signIns = useSignInWays();
  const [token, setToken] = useState(() => location.hash.slice(1));
  const { preview, markGone } = useInvitePreview(token);
  const action = useAction();
  const opening = useAction();
  const [joined, setJoined] = useState<Org>();

  useEffect(() => {
    if (location.hash) history.replaceState(null, "", location.pathname);
  }, []);

  const goHome = useEffectEvent(onHome);
  useEffect(() => {
    if (!token && canPaste === false) goHome();
  }, [token, canPaste]);

  if (joined)
    return (
      <Gate
        title={`You're in ${joined.name}`}
        lede={`You hold one of its seats as ${ROLE_WORDS[joined.role]}.`}
      >
        <Problem>{opening.problem}</Problem>
        <GateActions>
          <Btn
            primary
            busy={opening.busy}
            onClick={() =>
              void opening.run(
                () => onJoined(joined.id),
                (error) =>
                  `${problemText(error)} Reload the page to try again.`,
              )
            }
          >
            Open {joined.name}
          </Btn>
        </GateActions>
      </Gate>
    );

  if (!token)
    return canPaste ? (
      <PasteLink follow={follow} onToken={setToken} />
    ) : (
      <Loading />
    );

  if (preview.state === "gone")
    return (
      <Gate
        title="This invite has ended"
        lede="It was already used, taken back, or is over 7 days old."
        say="Ask whoever sent it for a new one."
      >
        <GateActions>
          <Btn onClick={onHome}>Go to your account</Btn>
        </GateActions>
      </Gate>
    );

  const orgName = preview.state === "ready" ? preview.orgName : null;
  const name = user?.fullName || user?.username || "Your account";
  const ways = new Intl.ListFormat("en", { type: "conjunction" }).format(
    signIns.map((way) => way.name),
  );

  return (
    <Gate
      title={orgName ? `Join ${orgName}` : "Join an org"}
      lede="Someone there sent you this invite. You take one of its seats."
      say="Your org sees your seat email, never your personal hosts or unrelated personal addresses. The invite works with any account."
    >
      <GateWho
        lead={<Avatar size={36} />}
        name={name}
        detail={`This browser's account. Signs in with ${ways}.`}
        action={
          <Txt
            disabled={action.busy}
            onClick={() => void signOut({ redirectUrl: `${JOIN}#${token}` })}
          >
            Not you?
          </Txt>
        }
      />
      <Problem>{action.problem}</Problem>
      <GateActions>
        <Btn
          primary
          busy={action.busy}
          onClick={() =>
            void action.run(
              async () => {
                try {
                  const org = await (
                    await client("join the org")
                  ).joinOrg({ token });
                  loadLogos([org], getToken);
                  setJoined(org);
                } catch (error) {
                  if (error instanceof ApiProblem && error.status === 404) {
                    markGone();
                    return;
                  }
                  throw error;
                }
              },
              (error) => problemText(error),
            )
          }
        >
          {action.busy
            ? "Joining"
            : orgName
              ? `Join ${orgName}`
              : "Join the org"}
        </Btn>
        <a
          className={btnClass({})}
          href={buildJoinDeepLink(token, apiOrigin || config.apiUrl)}
        >
          Open in Sikemux
        </a>
        <Btn disabled={action.busy} onClick={onHome}>
          Not now
        </Btn>
      </GateActions>
    </Gate>
  );
}

/** Where a person who has the link somewhere else puts it. */
function PasteLink({
  follow,
  onToken,
}: {
  follow: Follow;
  onToken: (token: string) => void;
}) {
  const [link, setLink] = useState("");
  const [problem, setProblem] = useState<string>();
  return (
    <Gate
      title="Join an org"
      lede="Paste the invite you were sent. You can be in as many orgs as you're invited to."
      back={
        <a className="txt" href={HOSTS} onClick={follow(HOSTS)}>
          <IconArrowLeft size={14} />
          Back
        </a>
      }
      say="Came from a link? This link doesn't include an invite. Ask the org's owner or an admin for a new one."
    >
      <form
        onSubmit={(event) => {
          event.preventDefault();
          const token = /#([\w-]{43})$/.exec(link.trim())?.[1];
          if (token) onToken(token);
          else
            setProblem(
              "That isn't a whole invite link. Copy all of it, including what follows the #.",
            );
        }}
      >
        <label className={problem ? "gf bad" : "gf"}>
          <span>Invite link</span>
          <span className="gfi">
            <input
              aria-label="Invite link"
              placeholder={`${window.location.origin}${JOIN}#…`}
              value={link}
              autoFocus
              autoComplete="off"
              onChange={(event) => {
                setLink(event.target.value);
                setProblem(undefined);
              }}
            />
          </span>
        </label>
        <Problem>{problem}</Problem>
        <GateActions>
          <Btn primary type="submit" disabled={!link.trim()}>
            Continue
          </Btn>
        </GateActions>
      </form>
    </Gate>
  );
}
