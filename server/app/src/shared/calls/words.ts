import { english, type Say } from "../lib/say";

export const OVERRULED = "Overruled";
export const OVERRULED_UNDONE = "Overruled, then undone";
export const STANDS_AGAIN = "It stands again";
export const FROM_NOW_ON = "Decisions like this come to you from now on";

/** What was decided, quoted, never as the person's own words. */
export const quoted = (text: string, say: Say = english) =>
  say("“{text}”", { text });

/** When the week's count came: `Monday · 09:00`, or `Monday · 9:00 AM` on a 12-hour clock. */
export function weekCame(
  at: number,
  say: Say = english,
  hour12 = false,
): string {
  const days = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
  ];
  const day = say(days[new Date(at).getDay()]);
  const time = new Date(at).toLocaleTimeString(undefined, {
    hour: hour12 ? "numeric" : "2-digit",
    minute: "2-digit",
    hour12,
  });
  return say("{day} · {time}", { day, time });
}

/** The chief's count of a week, as the Mac words it. */
export function weekCount(
  week: {
    decided: number;
    overruled: number;
    answered: number;
    asPicked: number;
  },
  say: Say = english,
): string {
  const { decided, overruled } = week;
  const first =
    decided === 1
      ? overruled === 0
        ? say("Last week I decided 1 thing, and you overruled none.")
        : say("Last week I decided 1 thing, and you overruled {overruled}.", {
            overruled,
          })
      : overruled === 0
        ? say("Last week I decided {decided} things, and you overruled none.", {
            decided,
          })
        : say(
            "Last week I decided {decided} things, and you overruled {overruled}.",
            { decided, overruled },
          );
  if (!week.answered) return first;
  const second =
    week.answered === 1
      ? say("You answered {picked} of 1 ask as I picked.", {
          picked: week.asPicked,
        })
      : say("You answered {picked} of {answered} asks as I picked.", {
          picked: week.asPicked,
          answered: week.answered,
        });
  return say("{first} {second}", { first, second });
}
