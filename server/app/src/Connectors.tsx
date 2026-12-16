import { formatAgo } from "./shared/lib/format";
import { IconExternal, IconKey, IconRefresh } from "@shared/ui/Icons";

import { iconMark } from "./marks.ts";
import { PluginMark } from "./PluginMark.tsx";
import { bySignIn, serviceName, type Load, type SignIn } from "./SignIns.tsx";
import { Btn, btnClass, Nothing, Page, Problem, Section } from "./ui.tsx";
import "./hosts.css";

const COUNTED = [
  "",
  "one connector",
  "two connectors",
  "three connectors",
  "four connectors",
  "five connectors",
  "six connectors",
  "seven connectors",
  "eight connectors",
  "nine connectors",
];

const LEDE = "The connectors your hosts used in the last 30 days.";

export function ConnectorsPage({ signIns: load }: { signIns: Load }) {
  if (load.state === "failed")
    return (
      <Page
        title="Connectors"
        lede={LEDE}
        mark={iconMark("plug")}
        scene="you"
        tone="failed"
      >
        <Nothing
          title="Connectors didn't load"
          actions={
            <Btn quiet onClick={() => location.reload()}>
              <IconRefresh size={14} />
              Try again
            </Btn>
          }
        >
          Your agents can still use them.
        </Nothing>
        <Problem>{load.message}</Problem>
      </Page>
    );

  if (load.state === "loading")
    return (
      <Page title="Connectors" lede={LEDE} mark={iconMark("plug")} scene="you">
        <Section label="Last 30 days" busy />
      </Page>
    );

  const signIns = bySignIn(load.uses);
  if (signIns.length === 0)
    return (
      <Page title="Connectors" lede={LEDE} mark={iconMark("plug")} scene="you">
        <Nothing
          title="Nothing used yet"
          actions={
            <a className={btnClass({})} href="sikemux://">
              <IconExternal size={14} />
              Open Sikemux
            </a>
          }
        >
          When an agent uses a sign-in from your vault, it shows here.
        </Nothing>
      </Page>
    );

  return (
    <Page
      title="Connectors"
      lede={`The ${COUNTED[signIns.length] ?? `${signIns.length} connectors`} your hosts used in the last 30 days.`}
      mark={iconMark("plug")}
      scene="you"
    >
      <div className="con-list">
        {signIns.map((signIn) => (
          <ConnectorRow key={signIn.entryId} signIn={signIn} />
        ))}
      </div>
    </Page>
  );
}

function ConnectorRow({ signIn }: { signIn: SignIn }) {
  return (
    <div className="con-row">
      <PluginMark
        plugin={signIn.plugin}
        size={30}
        fallback={<IconKey size={20} />}
      />
      <span className="con-name">
        <b>{serviceName(signIn.plugin)}</b>
        <span className="con-hosts">
          {signIn.hosts.map((host) => (
            <span
              key={host.key}
              className="con-host"
              title={`Last used ${formatAgo(host.lastAt)}`}
            >
              {host.name}
              {signIn.hosts.length > 1 ? (
                <small>{formatAgo(host.lastAt)}</small>
              ) : null}
            </span>
          ))}
        </span>
      </span>
      <span className="con-when">{formatAgo(signIn.lastAt)}</span>
    </div>
  );
}
