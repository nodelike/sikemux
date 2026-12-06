import { IconClose } from "@shared/ui/Icons";

import sikemuxMark from "../../../../brand/mark/mark-purple.svg";

export const ARTIFACT_ATTRIBUTION_URL = "https://sikemux.com?ref=artifact";

const FALSE_VALUES = new Set(["0", "false", "off", "no", "none"]);

export function isAttributionHiddenByQuery(search: string): boolean {
  const params = new URLSearchParams(search);
  for (const key of ["hideAttribution", "hide_attribution"]) {
    const value = params.get(key);
    if (value !== null && !FALSE_VALUES.has(value.trim().toLowerCase())) {
      return true;
    }
  }
  const attribution = params.get("attribution");
  if (
    attribution !== null &&
    FALSE_VALUES.has(attribution.trim().toLowerCase())
  ) {
    return true;
  }
  return false;
}

export function ArtifactFooter({ onDismiss }: { onDismiss: () => void }) {
  return (
    <footer className="sh-page-foot" aria-label="Sikemux attribution">
      <a
        className="sh-foot-brand"
        href={ARTIFACT_ATTRIBUTION_URL}
        target="_blank"
        rel="noopener"
      >
        <img className="sh-foot-mark" src={sikemuxMark} alt="" />
        <span>Made with Sikemux</span>
      </a>
      <div className="sh-foot-actions">
        <a
          className="sh-foot-cta"
          href={ARTIFACT_ATTRIBUTION_URL}
          target="_blank"
          rel="noopener"
        >
          Get Sikemux
        </a>
        <button
          type="button"
          className="sh-foot-dismiss"
          onClick={onDismiss}
          aria-label="Hide attribution footer"
          title="Hide footer"
        >
          <IconClose size={13} />
        </button>
      </div>
    </footer>
  );
}
