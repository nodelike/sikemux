import { IconShieldCheck } from "@shared/ui/Icons";
import type {
  OrgOffer,
  TeamAccess,
  WorkAddress,
  WorkAddressProven,
} from "@sikemux/protocol";
import { useEffect, useRef, useState } from "react";

import { problemText } from "./api.ts";
import { useAppUser } from "./auth/context.tsx";
import { OrgAvatar } from "./Avatar.tsx";
import { useClient } from "./client.ts";
import { GoogleMark } from "./icons.tsx";
import {
  Btn,
  Card,
  Confirm,
  EmptyState,
  Notice,
  Problem,
  Row,
  Rows,
  Section,
  SkeletonRows,
  Tile,
  useAction,
  useToast,
} from "./kit/index.ts";
import { WORK_ADDRESS } from "./navigation.ts";
import { formatDay } from "./shared/lib/format";

/** Addresses the person proved through Google are theirs at a domain an org verified, so they can join it. */
export function WorkAddressesCard({ team }: { team: TeamAccess }) {
  const { user } = useAppUser();
  const client = useClient();
  const action = useAction();
  const { run } = action;
  const say = useToast();
  const [working, setWorking] = useState<string>();
  const [removing, setRemoving] = useState<WorkAddress>();
  const [addresses, setAddresses] = useState<WorkAddress[]>();
  const [verifying, setVerifying] = useState(false);
  const [failed, setFailed] = useState(false);
  const [proven, setProven] = useState<WorkAddressProven>();
  const returned = useRef(false);
  const orgsOpen = team === "sold" || team === "preview";
  const open = verifying && orgsOpen;

  useEffect(() => {
    void (async () => {
      const list = await (
        await client("list work addresses")
      ).listWorkAddresses();
      setAddresses(list.workAddresses);
      setVerifying(list.verifying);
    })().catch(() => setFailed(true));
  }, [client]);

  useEffect(() => {
    if (returned.current || location.pathname !== WORK_ADDRESS) return;
    returned.current = true;
    const back = new URLSearchParams(location.search);
    history.replaceState(null, "", "/");
    const code = back.get("code");
    const state = back.get("state");
    if (!code || !state) return;
    void run(async () => {
      const done = await (
        await client("verify the work address")
      ).finishWorkAddressVerify({ code, state });
      await user?.reload().catch(() => undefined);
      setProven(done);
      setAddresses((now) => [
        ...(now ?? []).filter((each) => each.id !== done.workAddress.id),
        done.workAddress,
      ]);
    }, problemText);
  }, [run, client, user]);

  const start = () => {
    setWorking("start");
    return action.run(async () => {
      const { url } = await (
        await client("verify a work address")
      ).startWorkAddressVerify();
      location.assign(url);
    }, problemText);
  };

  const remove = (address: WorkAddress) => {
    setWorking(address.id);
    return action.run(async () => {
      await (
        await client("remove the work address")
      ).removeWorkAddress(address.id);
      setAddresses((now) => now?.filter((each) => each.id !== address.id));
      if (proven?.workAddress.id === address.id) setProven(undefined);
      setRemoving(undefined);
      say(`Your address at ${address.domain} is no longer verified.`);
    }, problemText);
  };

  if (!addresses && !failed && orgsOpen)
    return (
      <Section
        label="Work addresses"
        foot="Your personal sign-in stays separate."
      >
        <SkeletonRows rows={1} lead="squircle" />
      </Section>
    );
  if (!addresses || (addresses.length === 0 && !open && !action.problem))
    return null;

  const verify = (
    <Btn
      small
      busy={action.busy && working === "start"}
      disabled={action.busy}
      onClick={() => void start()}
    >
      <GoogleMark />
      Verify a work address
    </Btn>
  );

  return (
    <>
      <Section
        label="Work addresses"
        count={addresses.length || undefined}
        aside={open && addresses.length > 0 ? verify : undefined}
        foot="Your personal sign-in stays separate."
      >
        {addresses.length === 0 ? (
          <Card>
            <EmptyState
              title="No work addresses yet"
              actions={open ? verify : undefined}
            >
              Verify a work Google account to join orgs at your work domain.
            </EmptyState>
          </Card>
        ) : (
          <Rows>
            {addresses.map((address) => (
              <Row
                key={address.id}
                lead={
                  <Tile>
                    <IconShieldCheck size={15} />
                  </Tile>
                }
                name={address.domain}
                detail={`Verified ${formatDay(address.provenAt, "short")}.${address.orgName ? ` Lets you join ${address.orgName}.` : ""}`}
                end={
                  <Btn
                    quiet
                    small
                    aria-label={`Remove ${address.domain}`}
                    disabled={action.busy}
                    onClick={() => {
                      action.clear();
                      setRemoving(address);
                    }}
                  >
                    Remove
                  </Btn>
                }
              />
            ))}
          </Rows>
        )}
        {open && proven?.offer ? (
          <OfferBanner
            offer={proven.offer}
            sitting={proven.sitting}
            onJoined={(org) => {
              setProven(undefined);
              say(`You joined ${org.name}`);
            }}
          />
        ) : null}
        {!removing ? <Problem>{action.problem}</Problem> : null}
      </Section>

      {removing ? (
        <Confirm
          title={`Remove ${removing.domain}?`}
          label="Remove"
          danger
          busy={action.busy}
          problem={action.problem}
          onCancel={() => {
            action.clear();
            setRemoving(undefined);
          }}
          onConfirm={() => void remove(removing)}
        >
          <p>
            You can verify it again any time. Any org you already joined stays
            as it is.
          </p>
        </Confirm>
      ) : null}
    </>
  );
}

function OfferBanner({
  offer,
  sitting,
  onJoined,
}: {
  offer: OrgOffer;
  sitting: string | undefined;
  onJoined: (org: { name: string }) => void;
}) {
  const client = useClient();
  const action = useAction();
  const join = () =>
    action.run(
      async () => {
        await (
          await client("join the org")
        ).joinOrgByDomain({ orgId: offer.orgId, sitting });
        onJoined(offer);
      },
      (error) => `${problemText(error)} You did not join.`,
    );
  return (
    <>
      <Notice
        icon={<OrgAvatar org={{ id: offer.orgId }} size={28} />}
        title={`${offer.name} uses ${offer.domain}`}
        actions={
          <Btn
            primary
            small
            busy={action.busy}
            disabled={!offer.seatFree}
            onClick={() => void join()}
          >
            Join
          </Btn>
        }
      >
        {offer.seatFree
          ? "You can join now, on a free seat."
          : "Every seat is taken. Ask its owner to add one."}
      </Notice>
      <Problem>{action.problem}</Problem>
    </>
  );
}
