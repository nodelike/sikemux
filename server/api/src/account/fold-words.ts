import type { FoldWhy } from "@sikemux/protocol";

/** What the web app and both phones say about a fold, so the three never word it apart. */

export function catchWords({
  why,
  orgName,
}: {
  why: FoldWhy;
  orgName: string | undefined;
}): { title: string; words: string } {
  return {
    title: "Already on Sikemux?",
    words: `You just made a new account with this address${
      why === "invite" && orgName ? ` to join ${orgName}` : ""
    }. If you already have a Sikemux account, sign in with it to bring the org seat over, or keep this as a standalone work account.`,
  };
}

/** The line above the sign-in while a fold waits for the person's other account. */
export function waitingWords(why: FoldWhy): string {
  return why === "seat"
    ? "Sign in with the account that holds the seat, to bring it to your own."
    : "Sign in with your own account to bring over the org seat you just started.";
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
        ? `Your ${plural ? "seats" : "seat"} in ${seatList}`
        : "Your org seat";
    return {
      title: `Bring ${plural ? "these seats" : "this seat"} to ${kept}?`,
      words: `${seatPhrase} will move to ${kept}. Your personal sign-in stays separate from your work email.`,
      doneTitle: plural ? "Seats brought over" : "Seat brought over",
      doneWords: fromApp
        ? `${seatPhrase} ${plural ? "are" : "is"} now on ${kept}. Return to Sikemux to keep working.`
        : `${seatPhrase} ${plural ? "are" : "is"} now on ${kept}. Sign in to that account to keep working.`,
    };
  }
  return {
    title: "Bring this seat to this account?",
    words: [
      seats,
      `Your work address is recorded for ${orgName ?? "the org"} without changing your personal sign-in.`,
    ]
      .filter(Boolean)
      .join(" "),
    doneTitle: "Seat brought over",
    doneWords:
      "Your org seat is on this account now. Your personal sign-in stays separate from your work email.",
  };
}
