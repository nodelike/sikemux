import {
  IconDownload,
  IconLaptop,
  IconPhone,
  IconPlus,
  IconRefresh,
  IconServer,
} from "@shared/ui/Icons";
import type { AccountEvent, Device } from "@sikemux/protocol";
import { Suspense, useCallback, useEffect, useRef, useState } from "react";

import { api, problemText, signedInToken } from "./api.ts";
import { useAppAuth } from "./auth/context.tsx";
import {
  Btn,
  btnClass,
  Card,
  Confirm,
  DataTable,
  EmptyState,
  Page,
  SearchBar,
  SkeletonTable,
  Tabs,
  Td,
  Tile,
  Toolbar,
  Tr,
  useAction,
  useToast,
  Who,
  type Column,
  type Follow,
} from "./kit/index.ts";
import { APPS, HOST, HOSTS } from "./navigation.ts";
import { ShedNotHost } from "./pages.ts";
import { formatAgo, formatDay } from "./shared/lib/format";
import { platformName } from "./shared/remote/access";

export type Load =
  | { state: "loading" }
  | { state: "failed"; message: string }
  | { state: "loaded"; devices: Device[] };

/** The account's devices, read once and then kept current by `apply` and `reload`. */
export function useDevices(ready: boolean) {
  const { isSignedIn, getToken } = useAppAuth();
  const [load, setLoad] = useState<Load>({ state: "loading" });
  const reading = useRef(0);

  const read = useCallback(async () => {
    const attempt = ++reading.current;
    try {
      const token = await signedInToken(getToken, "see your devices");
      const list = await api(token).listDevices();
      if (attempt === reading.current)
        setLoad({ state: "loaded", devices: list.devices });
    } catch (error) {
      if (attempt !== reading.current) return;
      setLoad((current) =>
        current.state === "loaded"
          ? current
          : { state: "failed", message: problemText(error) },
      );
    }
  }, [getToken]);

  useEffect(() => {
    if (!ready || !isSignedIn) return;
    void read();
    return () => {
      reading.current += 1;
    };
  }, [ready, isSignedIn, read]);

  const drop = useCallback((key: string) => {
    setLoad((current) =>
      current.state === "loaded"
        ? {
            state: "loaded",
            devices: current.devices.filter((device) => device.key !== key),
          }
        : current,
    );
  }, []);

  /** Events name what changed but not what it is now, so anything but a removal rereads the list. */
  const apply = (events: AccountEvent[]) => {
    for (const event of events)
      if (event.type === "device.revoked" && event.key) drop(event.key);
    if (
      events.some(
        (event) =>
          event.type === "device.added" || event.type === "device.changed",
      )
    )
      void read();
  };

  const remove = async (key: string) => {
    const token = await signedInToken(getToken, "remove a device");
    await api(token).removeDevice(key);
    drop(key);
  };

  return { load, reload: () => void read(), apply, remove };
}

const DOWNLOAD = "https://sikemux.com";

const shortKey = (key: string) => {
  const head = key.slice(0, 8).toUpperCase();
  return head.length > 4 ? `${head.slice(0, 4)} ${head.slice(4)}` : head;
};

const CONSEQUENCE: Record<Device["role"], string> = {
  host: "It leaves your account and stops hearing about it. The phones paired to it keep working.",
  client:
    "It is signed out and removed from every host, so it can't connect to them until it signs in and is allowed again.",
};

type Tab = "hosts" | "apps";

const HOST_COLS: Column[] = [
  { name: "Name", width: "minmax(0, 2fr)" },
  { name: "Platform", width: "minmax(0, 1fr)", from: "mid" },
  { name: "Channel", width: "minmax(0, 1fr)", from: "wide" },
  { name: "Key fingerprint", width: "minmax(118px, 1fr)", from: "mid" },
  { name: "Last seen", width: "112px", from: "mid" },
  { width: "88px" },
];

const APP_COLS: Column[] = [
  { name: "Name", width: "minmax(0, 1.6fr)" },
  { name: "Platform", width: "minmax(0, 1fr)", from: "mid" },
  { name: "Last seen", width: "112px", from: "mid" },
  { width: "88px" },
];

const seen = (device: Device) =>
  device.lastSeenAt ? formatAgo(device.lastSeenAt) : "Never";

function DeviceGlyph({ device }: { device: Device }) {
  const Glyph =
    device.role === "host"
      ? device.platform === "linux"
        ? IconServer
        : IconLaptop
      : device.platform === "ios" || device.platform === "android"
        ? IconPhone
        : IconLaptop;
  return (
    <Tile>
      <Glyph size={15} />
    </Tile>
  );
}

export function DevicesPage({
  tab,
  load,
  remove,
  staff,
  follow,
}: {
  tab: Tab;
  load: Load;
  remove: (key: string) => Promise<void>;
  staff: boolean;
  follow: Follow;
}) {
  const say = useToast();
  const removing = useAction();
  const [asked, setAsked] = useState<Device | null>(null);
  const [query, setQuery] = useState("");

  const onHosts = tab === "hosts";
  const devices = load.state === "loaded" ? load.devices : undefined;
  const hosts = devices?.filter((device) => device.role === "host");
  const apps = devices?.filter((device) => device.role === "client");
  const mine = onHosts ? hosts : apps;
  const wanted = query.trim().toLowerCase();
  const shown = mine?.filter((device) =>
    `${device.name} ${platformName(device.platform)}`
      .toLowerCase()
      .includes(wanted),
  );
  const cols = onHosts ? HOST_COLS : APP_COLS;

  const close = () => {
    removing.clear();
    setAsked(null);
  };

  return (
    <Page
      title="Devices"
      sub={
        onHosts
          ? "Computers your agents run on."
          : "Phones, browsers and terminals signed in to your account."
      }
      actions={
        onHosts ? (
          <a
            className={btnClass({ primary: true })}
            href={HOST}
            onClick={follow(HOST)}
          >
            <IconPlus size={14} />
            Approve a host
          </a>
        ) : undefined
      }
      tabs={
        <Tabs
          label="Devices"
          current={onHosts ? HOSTS : APPS}
          follow={follow}
          tabs={[
            { to: HOSTS, name: "Hosts", count: hosts?.length ?? null },
            { to: APPS, name: "Phones & apps", count: apps?.length ?? null },
          ]}
        />
      }
    >
      {load.state === "failed" ? (
        <Card>
          <EmptyState
            title="Your devices didn't load"
            actions={
              <Btn small onClick={() => location.reload()}>
                <IconRefresh size={14} />
                Try again
              </Btn>
            }
          >
            {load.message} They still work with each other.
          </EmptyState>
        </Card>
      ) : (
        <div className="listing">
          <Toolbar>
            <SearchBar
              label={onHosts ? "Find a host" : "Find a device"}
              value={query}
              onChange={setQuery}
            />
          </Toolbar>
          {!shown ? (
            <SkeletonTable
              label={onHosts ? "Hosts" : "Phones and apps"}
              cols={cols}
              rows={3}
              lead="squircle"
              cells={
                onHosts
                  ? [
                      { size: 56 },
                      { size: 50 },
                      { size: 76 },
                      { size: 60 },
                      null,
                    ]
                  : [{ size: 56 }, { size: 60 }, null]
              }
            />
          ) : (
            <DataTable
              label={onHosts ? "Hosts" : "Phones and apps"}
              cols={cols}
            >
              {shown.map((device) => (
                <Tr key={device.key}>
                  <Td>
                    <Who
                      lead={<DeviceGlyph device={device} />}
                      name={device.name}
                      detail={`Added ${formatDay(device.createdAt, "short")}`}
                      phone={
                        onHosts ? (
                          <>
                            {seen(device)}, key{" "}
                            <span className="mono">{shortKey(device.key)}</span>
                          </>
                        ) : (
                          `${platformName(device.platform)}, ${seen(device)}`
                        )
                      }
                    />
                  </Td>
                  <Td from="mid">{platformName(device.platform)}</Td>
                  {onHosts ? (
                    <>
                      <Td from="wide">
                        <span className="cap-first">
                          {device.channel ?? "—"}
                        </span>
                      </Td>
                      <Td from="mid">
                        <span className="mono" title={device.key}>
                          {shortKey(device.key)}
                        </span>
                      </Td>
                    </>
                  ) : null}
                  <Td from="mid">{seen(device)}</Td>
                  <Td end>
                    <Btn
                      quiet
                      small
                      aria-label={`Remove ${device.name}`}
                      onClick={() => {
                        removing.clear();
                        setAsked(device);
                      }}
                    >
                      Remove
                    </Btn>
                  </Td>
                </Tr>
              ))}
              {shown.length ? null : wanted ? (
                <EmptyState
                  title={onHosts ? "No host matches" : "No device matches"}
                  actions={
                    <Btn small onClick={() => setQuery("")}>
                      Clear search
                    </Btn>
                  }
                />
              ) : onHosts ? (
                <EmptyState
                  title="Add your first host"
                  actions={
                    <>
                      <a className={btnClass({ small: true })} href={DOWNLOAD}>
                        <IconDownload size={14} />
                        Get Sikemux for Mac
                      </a>
                      <a
                        className={btnClass({ small: true })}
                        href={HOST}
                        onClick={follow(HOST)}
                      >
                        Approve a host
                      </a>
                    </>
                  }
                >
                  Open Sikemux on a computer and sign in, and it shows here. On
                  a Linux server, run{" "}
                  <code className="mono">sikemux login</code>, then enter its
                  code here.
                </EmptyState>
              ) : (
                <EmptyState title="No apps yet">
                  Sign in to Sikemux on your phone, and it shows here.
                </EmptyState>
              )}
            </DataTable>
          )}
        </div>
      )}
      {staff && onHosts && load.state === "loaded" ? (
        <Suspense fallback={null}>
          <ShedNotHost follow={follow} />
        </Suspense>
      ) : null}
      {asked ? (
        <Confirm
          title={`Remove ${asked.name}?`}
          problem={removing.problem}
          busy={removing.busy}
          label={asked.role === "host" ? "Remove host" : "Remove device"}
          danger
          onCancel={close}
          onConfirm={() =>
            void removing.run(async () => {
              await remove(asked.key);
              setAsked(null);
              say(`Removed ${asked.name}.`);
            }, problemText)
          }
        >
          <p>{CONSEQUENCE[asked.role]}</p>
        </Confirm>
      ) : null}
    </Page>
  );
}
