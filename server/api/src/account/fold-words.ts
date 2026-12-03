import type { FoldWhy } from "@sikemux/protocol";

/** What the web app and both phones say about a fold, so the three never word it apart. */

export function catchWords({
  mustFold,
  why,
  address,
  orgName,
}: {
  mustFold: boolean;
  why: FoldWhy;
  address: string;
  orgName: string | undefined;
}): { title: string; words: string } {
  if (mustFold && why === "domain")
    return {
      title: `This is an ${orgName ?? "org"} address`,
      words: `Addresses at ${address.split("@")[1] ?? "this domain"} belong to ${orgName ?? "your org"}, so one can't start a separate Sikemux account. Sign in to your Sikemux account to link this work address and join ${orgName ?? "the org"}. Once linked, it can sign you in too.`,
    };
  if (mustFold)
    return {
      title: "This address is already on Sikemux",
      words:
        "This address is already linked to a Sikemux account, so it can't start a separate one. Sign in to that account to finish linking it.",
    };
  return {
    title: "Already on Sikemux?",
    words: `You just made a new account with this address${
      why === "invite" && orgName ? ` to join ${orgName}` : ""
    }. If you already have a Sikemux account, sign in with it and bring the address over, so you keep one account.`,
  };
}

/** The line above the sign-in while a fold waits for the person's other account. */
export function waitingWords(why: FoldWhy): string {
  return why === "seat"
    ? "Sign in with the account that holds the seat, to bring it to your own."
    : "Sign in with your own account to bring over the address you just used.";
}

export function previewWords({
  why,
  kept: keptAccount,
  orgName,
  seats: seatOrgs,
  fromApp = false,
}: {
  why: FoldWhy;
  kept: string | null;
  orgName: string | null;
  seats: string[];
  fromApp?: boolean;
}): { title: string; words: string; doneTitle: string; doneWords: string } {
  const seatComing = why === "seat";
  const plural = seatOrgs.length > 1;
  const kept = keptAccount ?? "your own account";
  const seatList = seatOrgs.join(", ");
  const seats =
    seatOrgs.length > 0
      ? `Its seat${plural ? "s" : ""} in ${seatList} move${plural ? "" : "s"} to ${seatComing ? kept : "this account"}.`
      : "";
  if (seatComing) {
    const seatPhrase =
      seatOrgs.length > 0
        ? `Your ${plural ? "seats" : "seat"} in ${seatList} and this work address`
        : "Your seat and this work address";
    return {
      title: `Link ${plural ? "these seats" : "this seat"} to ${kept}?`,
      words: `${seatPhrase} will be linked to ${kept}, so you keep one account and can sign in with either address.`,
      doneTitle: plural ? "Seats linked" : "Seat linked",
      doneWords: fromApp
        ? `${seatPhrase} are now on ${kept}. You can sign in with this work address too — return to Sikemux to keep working.`
        : `${seatPhrase} are now on ${kept}. You can sign in with either address from here on.`,
    };
  }
  return {
    title: "Link this address to this account?",
    words: [
      seats,
      `The address will be linked${orgName ? ` for ${orgName}` : ""} to this account, so you can sign in with it too.`,
    ]
      .filter(Boolean)
      .join(" "),
    doneTitle: "Address linked",
    doneWords:
      "This work address is linked to your account now, and any seat it held is here. You can sign in with it too.",
  };
}
