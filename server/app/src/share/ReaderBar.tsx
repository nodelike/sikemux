import { IconLock } from "@shared/ui/Icons";
import { type ReactNode, useId } from "react";

import sikemuxMarkBlack from "../../../../brand/mark/mark-black.svg";
import sikemuxMark from "../../../../brand/mark/mark-purple.svg";
import sikemuxLockupBlack from "../../../../brand/wordmark/lockup-black.svg";
import sikemuxLockup from "../../../../brand/wordmark/lockup-purple.svg";
import { useAppUser, useAuthConfig } from "../auth/context.tsx";
import { Avatar } from "../Avatar.tsx";
import { useLight } from "./look.ts";

export const GET_SIKEMUX =
  "https://sikemux.com/?utm_source=share&utm_medium=share&utm_campaign=public-link";

/** Says that what is shared opens only with the whole link, and what that covers. */
export function SealedTag({ about }: { about: string }) {
  const tip = useId();
  return (
    <span className="sh-sealed">
      <button
        type="button"
        className="sh-tag"
        aria-label="End-to-end encrypted"
        aria-describedby={tip}
      >
        <IconLock size={13} />
        <span>End-to-end encrypted</span>
      </button>
      <span className="sh-tip" id={tip} role="tooltip">
        {about}
      </span>
    </span>
  );
}

/** The signed-in person, or the ways in for anyone else. */
function BarEnd({ onSignIn }: { onSignIn?: () => void }) {
  const { user, isLoaded, isSignedIn } = useAppUser();
  const selfHosted = useAuthConfig().provider === "oidc";
  if (isSignedIn && user)
    return (
      <a className="sh-me" href="/" title="Your account">
        <Avatar size={24} />
        <span>{user.fullName || "Your account"}</span>
      </a>
    );
  const waiting = isLoaded ? undefined : ({ visibility: "hidden" } as const);
  return (
    <>
      {onSignIn ? (
        <button
          type="button"
          className="sh-btn t sh-signin"
          style={waiting}
          onClick={onSignIn}
        >
          Sign in
        </button>
      ) : null}
      {selfHosted ? null : (
        <a className="sh-btn" href={GET_SIKEMUX} style={waiting}>
          Get Sikemux
        </a>
      )}
    </>
  );
}

/** The bar over what someone shared: whose app it is, what is shared, and who is looking. */
export function ReaderBar({
  badge,
  title,
  center,
  sealed,
  actions,
  onSignIn,
}: {
  badge?: ReactNode;
  title?: string;
  /** Replaces the plain title. Either one folds the wordmark to the mark on narrow screens. */
  center?: ReactNode;
  /** Who can open this, shown on the encryption tag beside the name. */
  sealed?: string;
  actions?: ReactNode;
  onSignIn?: () => void;
}) {
  const light = useLight();
  const name =
    center ??
    (title ? (
      <span className="sh-bar-title" title={title}>
        {title}
      </span>
    ) : null);
  return (
    <header className="sh-bar">
      <a className="sh-brand" href={GET_SIKEMUX} aria-label="Sikemux">
        <img
          className={name ? "sh-brand-wide" : undefined}
          src={light ? sikemuxLockupBlack : sikemuxLockup}
          alt=""
        />
        {name ? (
          <img
            className="sh-brand-mark"
            src={light ? sikemuxMarkBlack : sikemuxMark}
            alt=""
          />
        ) : null}
      </a>
      {badge}
      <span className="sh-gap" />
      {name || sealed ? (
        <>
          <span className="sh-center">
            {name}
            {sealed ? <SealedTag about={sealed} /> : null}
          </span>
          <span className="sh-gap" />
        </>
      ) : null}
      {actions}
      <BarEnd onSignIn={onSignIn} />
    </header>
  );
}
