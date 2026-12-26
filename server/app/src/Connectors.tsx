import { IconExternal, IconKey, IconRefresh } from "@shared/ui/Icons";
import { useState } from "react";

import {
  Btn,
  btnClass,
  Card,
  DataTable,
  EmptyState,
  Page,
  SearchBar,
  SkeletonTable,
  Td,
  Tile,
  Toolbar,
  Tr,
  Who,
  type Column,
} from "./kit/index.ts";
import { PluginMark } from "./PluginMark.tsx";
import { formatAgo } from "./shared/lib/format";
import { bySignIn, serviceName, type Load, type SignIn } from "./SignIns.tsx";

const COLS: Column[] = [
  { name: "Connector", width: "minmax(0, 1.2fr)" },
  { name: "Hosts", width: "minmax(0, 1.6fr)", from: "mid" },
  { name: "Last used", width: "112px" },
];

const hostNames = (signIn: SignIn) =>
  signIn.hosts.map((host) => host.name).join(", ");

export function ConnectorsPage({ signIns: load }: { signIns: Load }) {
  const [query, setQuery] = useState("");
  const wanted = query.trim().toLowerCase();
  const signIns = load.state === "loaded" ? bySignIn(load.uses) : undefined;
  const shown = signIns?.filter((signIn) =>
    `${serviceName(signIn.plugin)} ${hostNames(signIn)}`
      .toLowerCase()
      .includes(wanted),
  );
  return (
    <Page
      title="Connectors"
      sub="Connectors your hosts used in the last 30 days. Manage connections in the Sikemux app."
    >
      {load.state === "failed" ? (
        <Card>
          <EmptyState
            title="Connectors didn't load"
            actions={
              <Btn small onClick={() => location.reload()}>
                <IconRefresh size={14} />
                Try again
              </Btn>
            }
          >
            {load.message} Your agents can still use them.
          </EmptyState>
        </Card>
      ) : (
        <div className="listing">
          <Toolbar>
            <SearchBar
              label="Find a connector"
              value={query}
              onChange={setQuery}
            />
          </Toolbar>
          {!shown ? (
            <SkeletonTable
              label="Connectors"
              cols={COLS}
              rows={5}
              lead="squircle"
              cells={[{ size: 140 }, { size: 60 }]}
            />
          ) : (
            <DataTable label="Connectors" cols={COLS}>
              {shown.map((signIn) => (
                <Tr key={signIn.entryId}>
                  <Td>
                    <Who
                      lead={
                        <Tile>
                          <PluginMark
                            plugin={signIn.plugin}
                            size={16}
                            fallback={<IconKey size={15} />}
                          />
                        </Tile>
                      }
                      name={serviceName(signIn.plugin)}
                      phone={hostNames(signIn)}
                    />
                  </Td>
                  <Td from="mid">
                    <span
                      className="cut"
                      title={signIn.hosts
                        .map(
                          (host) =>
                            `${host.name}: last used ${formatAgo(host.lastAt)}`,
                        )
                        .join("\n")}
                    >
                      {hostNames(signIn)}
                    </span>
                  </Td>
                  <Td>{formatAgo(signIn.lastAt)}</Td>
                </Tr>
              ))}
              {shown.length ? null : wanted ? (
                <EmptyState
                  title="No connector matches"
                  actions={
                    <Btn small onClick={() => setQuery("")}>
                      Clear search
                    </Btn>
                  }
                />
              ) : (
                <EmptyState
                  title="Nothing used yet"
                  actions={
                    <a className={btnClass({ small: true })} href="sikemux://">
                      <IconExternal size={14} />
                      Open Sikemux
                    </a>
                  }
                >
                  When an agent uses a connector on one of your hosts, it shows
                  here.
                </EmptyState>
              )}
            </DataTable>
          )}
        </div>
      )}
    </Page>
  );
}
