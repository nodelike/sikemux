import { useAppUser, useAuthConfig } from "./auth/context.tsx";
import type {
  BillingCatalog,
  Org,
  OrgOffer,
  TeamAccess,
} from "@sikemux/protocol";
import { IconLink, IconPlus, IconUser, IconUsers } from "@shared/ui/Icons";
import { useEffect, useState } from "react";

import { problemText } from "./api.ts";
import { OrgAvatar } from "./Avatar.tsx";
import {
  NOT_OPEN,
  Quote,
  seatsWord,
  Stepper,
  useCheckout,
} from "./BillingShared.tsx";
import { useClient } from "./client.ts";
import { BringSeat } from "./Fold.tsx";
import {
  Btn,
  btnClass,
  Card,
  Field,
  Labelled,
  Notice,
  Page,
  Problem,
  Row,
  Rows,
  Section,
  SkeletonWords,
  Tile,
  useAction,
  type Follow,
} from "./kit/index.ts";
import { money, PER, priceOf, productOf, times } from "./money.ts";
import { HOSTS, JOIN, orgPath } from "./navigation.ts";

type Joined = (orgId: string) => Promise<void>;

const NAME_MAX = 64;

/** Starting an org of one's own, or joining one that takes the person in. */
export function StartPage({
  team,
  staff,
  orgs,
  offers,
  follow,
  onJoined,
}: {
  team: TeamAccess;
  staff: boolean;
  orgs: Org[];
  offers: OrgOffer[];
  follow: Follow;
  onJoined: Joined;
}) {
  const { user } = useAppUser();
  const selfHosted = useAuthConfig().provider === "oidc";
  const [naming, setNaming] = useState(false);
  const { catalog, canBuy, problem } = usePrices(team, selfHosted);
  const unit = catalog && priceOf(productOf(catalog, "team"), "month");
  const perSeat = unit && `${money(unit, { cents: false })} a seat a month.`;
  const preview = team === "preview";
  const own =
    preview && !staff
      ? orgs.find((org) => org.role === "owner" && org.preview)
      : undefined;
  const skipTo = orgs[0] ? orgPath(orgs[0].id) : HOSTS;

  if (naming && !own)
    return (
      <Page narrow title="Name your org" sub="You can change it later.">
        {preview || selfHosted ? (
          <PreviewForm
            perSeat={perSeat}
            selfHosted={selfHosted}
            onBack={() => setNaming(false)}
            onJoined={onJoined}
          />
        ) : (
          <SoldForm
            catalog={catalog}
            canBuy={canBuy}
            problem={problem}
            onBack={() => setNaming(false)}
          />
        )}
      </Page>
    );

  return (
    <Page
      narrow
      title={
        own || orgs.length > 0
          ? "Start or join an org"
          : `Welcome${user?.firstName ? `, ${user.firstName}` : ""}`
      }
      sub="Sikemux works on your own. Bring others in when you want to."
      notice={
        own ? (
          <Notice
            icon={<IconUsers size={16} />}
            title="One org each, for now"
            actions={
              <a
                className={btnClass({ small: true })}
                href={orgPath(own.id)}
                onClick={follow(orgPath(own.id))}
              >
                Open {own.name}
              </a>
            }
          >
            You already started {own.name}.
          </Notice>
        ) : undefined
      }
    >
      {offers.length > 0 ? (
        <Section label="Open to your work address">
          <Rows>
            {offers.map((offer) => (
              <OfferRow key={offer.orgId} offer={offer} onJoined={onJoined} />
            ))}
          </Rows>
        </Section>
      ) : null}
      <Section
        foot={
          <>
            Have a seat on another account? <BringSeat /> That account must have
            nothing else on it.
          </>
        }
      >
        <Rows>
          <Row
            lead={
              <Tile>
                <IconPlus size={15} />
              </Tile>
            }
            name={offers.length > 0 ? "Start your own org" : "Start an org"}
            detail={
              selfHosted
                ? "Covered by this server's license."
                : preview
                  ? "Free for up to 20 people in the preview."
                  : (perSeat ?? "Seats are paid by the month.")
            }
            end={
              <Btn
                primary
                small
                disabled={Boolean(own)}
                onClick={() => setNaming(true)}
              >
                Start
              </Btn>
            }
          />
          <Row
            lead={
              <Tile>
                <IconLink size={15} />
              </Tile>
            }
            name="Join with a link"
            detail="Paste the link somebody sent you."
            end={
              <a
                className={btnClass({ small: true })}
                href={JOIN}
                onClick={follow(JOIN)}
              >
                Paste a link
              </a>
            }
          />
          <Row
            lead={
              <Tile>
                <IconUser size={15} />
              </Tile>
            }
            name="Just me for now"
            detail="You can start or join an org any time."
            end={
              <a
                className={btnClass({ small: true })}
                href={skipTo}
                onClick={follow(skipTo)}
              >
                Skip
              </a>
            }
          />
        </Rows>
      </Section>
    </Page>
  );
}

/** Team's price, and whether the person may buy it, which only checkout needs to know. */
function usePrices(team: TeamAccess, selfHosted: boolean) {
  const client = useClient();
  const [state, setState] = useState<{
    catalog?: BillingCatalog;
    canBuy: boolean;
    problem?: string;
  }>({ canBuy: false });
  const sold = team === "sold";
  useEffect(() => {
    if (selfHosted) return;
    let current = true;
    void (async () => {
      try {
        const routes = await client("see Team");
        const [catalog, overview] = await Promise.all([
          routes.getBillingCatalog(),
          sold ? routes.getBilling() : undefined,
        ]);
        if (current) setState({ catalog, canBuy: overview?.canBuy ?? false });
      } catch (error) {
        if (current && sold)
          setState({
            canBuy: false,
            problem: `${problemText(error)} Reload the page to try again.`,
          });
      }
    })();
    return () => {
      current = false;
    };
  }, [client, sold, selfHosted]);
  return state;
}

function PreviewForm({
  perSeat,
  selfHosted,
  onBack,
  onJoined,
}: {
  perSeat?: string;
  selfHosted: boolean;
  onBack: () => void;
  onJoined: Joined;
}) {
  const client = useClient();
  const action = useAction();
  const [name, setName] = useState("");
  return (
    <form
      className="card form-card"
      onSubmit={(event) => {
        event.preventDefault();
        if (!name.trim() || action.busy) return;
        void action.run(
          async () => {
            const routes = await client("start a Team");
            const org = await routes.createOrg({ name: name.trim() });
            await onJoined(org.id);
          },
          (error) => `${problemText(error)} No org was started.`,
        );
      }}
    >
      <Labelled name="Org name">
        <Field
          placeholder="Acme"
          value={name}
          maxLength={40}
          autoFocus
          disabled={action.busy}
          onChange={(event) => setName(event.target.value)}
        />
      </Labelled>
      <p className="hint">
        {selfHosted ? (
          "Covered by this server's license."
        ) : (
          <>
            Free for up to 20 people in the preview.
            {perSeat ? ` After that, ${perSeat}` : ""}
          </>
        )}
      </p>
      <Problem>{action.problem}</Problem>
      <div className="form-acts">
        <Btn primary type="submit" busy={action.busy} disabled={!name.trim()}>
          Start org
        </Btn>
        <Btn disabled={action.busy} onClick={onBack}>
          Back
        </Btn>
      </div>
    </form>
  );
}

function SoldForm({
  catalog,
  canBuy,
  problem,
  onBack,
}: {
  catalog?: BillingCatalog;
  canBuy: boolean;
  problem?: string;
  onBack: () => void;
}) {
  const checkout = useCheckout();
  const [name, setName] = useState("");
  const [seats, setSeats] = useState(3);
  const [createdOrgId, setCreatedOrgId] = useState<string | null>(null);
  if (problem)
    return (
      <Card className="form-card">
        <Problem>{problem}</Problem>
        <div className="form-acts">
          <Btn onClick={onBack}>Back</Btn>
        </div>
      </Card>
    );
  if (!catalog)
    return (
      <Card className="form-card" aria-busy="true">
        <SkeletonWords width={90} under={260} />
        <SkeletonWords width={60} under={130} />
      </Card>
    );
  if (!canBuy)
    return (
      <Card className="form-card">
        <p className="hint">{NOT_OPEN}.</p>
        <div className="form-acts">
          <Btn onClick={onBack}>Back</Btn>
        </div>
      </Card>
    );
  const team = productOf(catalog, "team");
  const unit = priceOf(team, "month");
  const maxSeats = team?.maxQuantity ?? 1000;
  return (
    <form
      className="card form-card"
      onSubmit={(event) => {
        event.preventDefault();
        if (!name.trim() || checkout.busy) return;
        void checkout.go(async (routes) => {
          let orgId = createdOrgId;
          if (!orgId) {
            const org = await routes.createOrg({ name: name.trim() });
            orgId = org.id;
            setCreatedOrgId(orgId);
          }
          return routes.startCheckout({
            product: "team",
            interval: "month",
            quantity: seats,
            orgId,
          });
        });
      }}
    >
      <Labelled name="Org name">
        <Field
          placeholder="Acme"
          value={name}
          maxLength={NAME_MAX}
          autoFocus
          disabled={checkout.busy || createdOrgId !== null}
          onChange={(event) => setName(event.target.value)}
        />
      </Labelled>
      <p className="hint">People see it when you invite them.</p>
      <Labelled group name="Seats">
        <Stepper
          label="Seats"
          value={seats}
          min={1}
          max={maxSeats}
          onChange={setSeats}
        />
      </Labelled>
      {unit ? (
        <Quote
          lines={[[seatsWord(seats), `${money(unit, { cents: false })} each`]]}
          total={[
            "Total",
            `${money(times(unit, seats), { cents: false })} ${PER.month}`,
          ]}
        />
      ) : null}
      <Problem>{checkout.problem}</Problem>
      <div className="form-acts">
        <Btn primary type="submit" busy={checkout.busy} disabled={!name.trim()}>
          Start Team
        </Btn>
        <Btn disabled={checkout.busy} onClick={onBack}>
          Back
        </Btn>
      </div>
    </form>
  );
}

function OfferRow({ offer, onJoined }: { offer: OrgOffer; onJoined: Joined }) {
  const client = useClient();
  const action = useAction();
  const join = () =>
    void action.run(
      async () => {
        const org = await (
          await client("join the org")
        ).joinOrgByDomain({ orgId: offer.orgId });
        await onJoined(org.id);
      },
      (error) => `${problemText(error)} You did not join.`,
    );
  return (
    <Row
      wrap
      lead={<OrgAvatar org={{ id: offer.orgId }} size={28} />}
      name={offer.name}
      detail={
        offer.seatFree
          ? `Open to everyone at ${offer.domain}. You'd join as Member, on one of its free seats.`
          : "Every seat is taken. Ask its owner to add one."
      }
      end={
        <Btn
          small
          primary
          disabled={!offer.seatFree}
          busy={action.busy}
          onClick={join}
        >
          {offer.seatFree ? "Join" : "Full"}
        </Btn>
      }
    >
      {action.problem ? <Problem>{action.problem}</Problem> : null}
    </Row>
  );
}
