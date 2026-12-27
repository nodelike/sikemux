import { Gate, GateActions } from "./Frame.tsx";
import { btnClass } from "./kit/index.ts";

export const SIGNED_IN = "/signed-in";

/** Where Sikemux on the computer sends the browser once it has the answer. */
export function SignedIn() {
  const cancelled = new URLSearchParams(location.search).has("cancelled");

  return (
    <Gate
      title={cancelled ? "Sign-in cancelled" : "You're signed in"}
      lede={
        cancelled
          ? "Nothing changed. Try again from Sikemux."
          : "Sikemux on this computer is on your account."
      }
      say="You can close this tab."
    >
      <GateActions>
        <a className={btnClass({ primary: true })} href="sikemux://">
          Back to Sikemux
        </a>
      </GateActions>
    </Gate>
  );
}
