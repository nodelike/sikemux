import type { ReactNode } from "react";

import sikemuxMark from "../../../../brand/mark/mark-purple.svg";
import sikemuxLockup from "../../../../brand/wordmark/lockup-purple.svg";

export const GET_SIKEMUX =
  "https://sikemux.com/?utm_source=share&utm_medium=share&utm_campaign=public-link";

/** The bar over what someone shared: whose app it is, what is shared, and where to get Sikemux. */
export function ReaderBar({
  badge,
  title,
  center,
  actions,
}: {
  badge?: ReactNode;
  title?: string;
  /** Replaces the plain title, and folds the wordmark to the mark on narrow screens. */
  center?: ReactNode;
  actions?: ReactNode;
}) {
  return (
    <header className="sh-bar">
      <a className="sh-brand" href={GET_SIKEMUX} aria-label="Sikemux">
        <img
          className={center ? "sh-brand-wide" : undefined}
          src={sikemuxLockup}
          alt=""
        />
        {center ? (
          <img className="sh-brand-mark" src={sikemuxMark} alt="" />
        ) : null}
      </a>
      {badge}
      <span className="sh-gap" />
      {center ? (
        <>
          {center}
          <span className="sh-gap" />
        </>
      ) : title ? (
        <>
          <span className="sh-bar-title" title={title}>
            {title}
          </span>
          <span className="sh-gap" />
        </>
      ) : null}
      {actions}
      <a className="sh-btn" href={GET_SIKEMUX}>
        Get Sikemux
      </a>
    </header>
  );
}
