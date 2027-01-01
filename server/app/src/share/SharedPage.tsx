import { useAppAuth, useAuthConfig } from "../auth/context.tsx";
import { restoreStashedPageKeyHref } from "../auth/oidcPayload.ts";
import { parsePageLink } from "@shared/share/link";
import { lazy, Suspense, useEffect, useMemo } from "react";

import { useShareLook } from "./look.ts";
import { ReaderBar } from "./ReaderBar.tsx";
import { SandboxFrame } from "./SandboxFrame.tsx";
import { homeAction, ShareGate } from "./ShareGate.tsx";
import { useSharedArtifact } from "./useSharedArtifact.ts";
import "../chat/styles.css";
import "../chat/styles/share.css";

const UniversalReader = lazy(() => import("./reader/UniversalReader.tsx"));

const SEALED = "Only people with the full link can open this artifact.";

/**
 * A page someone shared, at `/p/<id>#<key>`: their HTML in a sandboxed frame under one thin bar
 * (self-hosted servers show no bar),
 * or, for a v3 share, its files in the universal reader.
 * Anyone with the link can view it without signing in. The key after `#` never leaves the browser.
 * Returning to the tab checks for a newer version with ETag.
 */
export default function SharedPage() {
  const { isSignedIn } = useAppAuth();
  const selfHosted = useAuthConfig().provider === "oidc";
  const link = useMemo(() => parsePageLink(restoreStashedPageKeyHref()), []);
  const { loaded, loader, scrollRef } = useSharedArtifact(link);
  useShareLook();

  const title = loaded.kind === "page" ? loaded.page.title.trim() : "";
  useEffect(() => {
    document.title = title ? `${title} · Sikemux` : "Shared artifact · Sikemux";
  }, [title]);
  if (!link)
    return (
      <ShareGate
        title="This link is missing part of itself"
        lede="Ask whoever shared it to send the whole link, including the part after #."
        icon="link"
        tone="failed"
        action={homeAction(Boolean(isSignedIn))}
      />
    );

  if (loaded.kind === "loading")
    return (
      <ShareGate
        title="Opening the shared artifact…"
        icon="file"
        tone="waiting"
        foot={false}
      />
    );

  if (loaded.kind === "failed")
    return (
      <ShareGate
        title="The artifact didn’t load"
        lede="Something went wrong fetching it. Reload the page, or ask whoever shared it if this keeps happening."
        icon="file"
        tone="failed"
        action={{ label: "Reload", onClick: () => location.reload() }}
      />
    );

  if (loaded.kind === "gone")
    return (
      <ShareGate
        title="This artifact isn’t shared any more"
        lede="The sharer stopped sharing it. Ask whoever shared it for a new link."
        icon="file"
        tone="waiting"
        action={homeAction(Boolean(isSignedIn))}
      />
    );

  if (loaded.page.version === 3)
    return (
      <Suspense
        fallback={
          <div className="shared-page">
            {selfHosted ? null : <ReaderBar title={title} sealed={SEALED} />}
          </div>
        }
      >
        <UniversalReader
          key={loaded.generation}
          link={link}
          proof={loaded.proof}
          page={loaded.page}
          scrollRef={scrollRef}
          scroll={loaded.scroll}
        />
      </Suspense>
    );

  return (
    <div className="shared-page">
      {selfHosted ? null : <ReaderBar title={title} sealed={SEALED} />}
      <SandboxFrame
        srcDoc={loaded.srcDoc}
        title={title || "Shared artifact"}
        loader={loader}
        scrollRef={scrollRef}
      />
    </div>
  );
}
