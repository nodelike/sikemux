import {
  IconCreditCard,
  IconMore,
  IconPanelLeft,
  IconPlus,
  IconScrollText,
  IconSearch,
  IconSettings,
  IconShieldCheck,
  IconUsers,
} from "@shared/ui/Icons";
import type { Org, TeamAccess } from "@sikemux/protocol";
import {
  useEffect,
  useRef,
  useState,
  useSyncExternalStore,
  type ReactNode,
} from "react";

import logo from "../../../brand/mark/mark-purple.svg";
import { useAppUser } from "./auth/context.tsx";
import { Avatar, OrgAvatar } from "./Avatar.tsx";
import { extraPages, type ExtraPage, type OrgAccess } from "./extensions.tsx";
import { Drawer, type Follow } from "./kit/index.ts";
import { ORG_PAGES, orgPath, START, type OrgPage } from "./navigation.ts";
import { frozen, renewable, ROLE_WORDS, seesPage } from "./orgs.ts";
import { Palette } from "./Palette.tsx";
import "./shell.css";

export type NavItem = {
  path: string;
  name: string;
  /** What a phone's tab bar calls it. */
  short?: string;
  icon: ReactNode;
  count?: number;
  /** Starts a labelled group of the sidebar. */
  cap?: string;
};

const ORG_NAV: Record<OrgPage, { icon: ReactNode; short?: string }> = {
  people: { icon: <IconUsers size={15} />, short: "People" },
  policy: { icon: <IconShieldCheck size={15} />, short: "Policies" },
  billing: { icon: <IconCreditCard size={15} /> },
  "audit-log": { icon: <IconScrollText size={15} />, short: "Audit" },
  settings: { icon: <IconSettings size={15} /> },
};

const OWN_ACCOUNT = "Your own account";
const NARROW = matchMedia("(max-width: 900px)");
const FOLDED_KEY = "sikemux.sidebar";

const onNarrow = (changed: () => void) => {
  NARROW.addEventListener("change", changed);
  return () => NARROW.removeEventListener("change", changed);
};

/** Whether the sidebar shows only its icons. A narrow window starts folded, and what's chosen there isn't kept. */
function useFolded(): [boolean, () => void] {
  const narrow = useSyncExternalStore(onNarrow, () => NARROW.matches);
  const [wide, setWide] = useState(
    () => localStorage.getItem(FOLDED_KEY) === "folded",
  );
  const [small, setSmall] = useState(true);
  if (narrow) return [small, () => setSmall(!small)];
  return [
    wide,
    () => {
      localStorage.setItem(FOLDED_KEY, wide ? "open" : "folded");
      setWide(!wide);
    },
  ];
}

/** The console around a page: you and each org in a strip, the pages of the one shown beside it, then the page. On a phone the strip runs across the top and the pages along the bottom. */
export function ConsoleShell({
  path,
  follow,
  go,
  you,
  orgs,
  current,
  team,
  billed,
  access,
  canStart,
  offered,
  children,
}: {
  path: string;
  follow: Follow;
  go: (to: string) => void;
  you: NavItem[];
  orgs: Org[];
  current?: Org;
  team: TeamAccess;
  billed: boolean;
  access: OrgAccess;
  canStart: boolean;
  offered: boolean;
  children: ReactNode;
}) {
  const { user } = useAppUser();
  const [folded, fold] = useFolded();
  const [finding, setFinding] = useState(false);
  const [more, setMore] = useState(false);
  const starting = path === START;
  const items = current ? pagesOf(current, billed, access) : you;
  const name =
    current?.name ?? (user?.fullName || user?.username || "Personal");
  const under = current ? standing(current, team) : OWN_ACCOUNT;
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (
        event.key.toLowerCase() !== "k" ||
        !(event.metaKey || event.ctrlKey) ||
        document.querySelector("dialog[open]:not(.palette)")
      )
        return;
      event.preventDefault();
      setFinding((open) => !open);
    };
    addEventListener("keydown", onKey);
    return () => removeEventListener("keydown", onKey);
  }, []);
  const search = () => {
    setMore(false);
    setFinding(true);
  };
  const links = (onFollow?: () => void) =>
    items.map((item) => (
      <NavLink
        key={item.path}
        {...item}
        at={path}
        follow={follow}
        onFollow={onFollow}
      />
    ));
  return (
    <div className={folded ? "shell folded" : "shell"}>
      <Strip
        at={starting ? START : (current?.id ?? "you")}
        you={name}
        orgs={orgs}
        team={team}
        canStart={canStart}
        offered={offered}
        follow={follow}
      />
      <aside className="rail">
        <div className="head">
          <span className="words lb">
            <b className="cut">{name}</b>
            <span className="cut">{under}</span>
          </span>
          <button
            type="button"
            className="icon-btn"
            aria-label={folded ? "Open the sidebar" : "Close the sidebar"}
            title={folded ? "Open the sidebar" : "Close the sidebar"}
            aria-expanded={!folded}
            onClick={fold}
          >
            <IconPanelLeft size={15} />
          </button>
        </div>
        <SearchLink onClick={search} />
        <nav aria-label="Pages">{links()}</nav>
      </aside>
      <main className="main">{children}</main>
      <nav className="tabbar" aria-label="Pages">
        {items.slice(0, 4).map((item) => (
          <a
            key={item.path}
            href={item.path}
            onClick={follow(item.path)}
            aria-current={item.path === path ? "page" : undefined}
          >
            {item.icon}
            <span>{item.short ?? item.name}</span>
          </a>
        ))}
        <button
          type="button"
          aria-haspopup="dialog"
          aria-current={
            items.slice(4).some((item) => item.path === path) || undefined
          }
          onClick={() => setMore(true)}
        >
          <IconMore size={15} />
          <span>More</span>
        </button>
      </nav>
      {more ? (
        <Drawer
          side="left"
          title={
            <span className="drawer-title">
              {name}
              <small>{under}</small>
            </span>
          }
          onClose={() => setMore(false)}
        >
          <SearchLink onClick={search} />
          <nav aria-label="All pages">{links(() => setMore(false))}</nav>
        </Drawer>
      ) : null}
      {finding ? (
        <Palette
          items={items}
          org={current}
          orgs={orgs}
          canStart={canStart}
          go={go}
          onClose={() => setFinding(false)}
        />
      ) : null}
    </div>
  );
}

const planWord = (org: Org, team: TeamAccess) =>
  org.preview
    ? "Preview"
    : !frozen(org)
      ? "Team"
      : renewable(org, team)
        ? "Frozen"
        : "Paused";

const standing = (org: Org, team: TeamAccess) =>
  `${ROLE_WORDS[org.role]}, ${planWord(org, team)}`;

function pagesOf(org: Org, billed: boolean, access: OrgAccess): NavItem[] {
  const extra = ({ page, name, short, icon }: ExtraPage) => ({
    page,
    name,
    short,
    icon,
  });
  return (Object.entries(ORG_PAGES) as [OrgPage, string][])
    .flatMap(([page, name]) => [
      ...extraPages.filter((each) => each.before === page).map(extra),
      { page, name, ...ORG_NAV[page] },
    ])
    .filter(({ page }) => seesPage(org, page, billed, access))
    .map(({ page, ...item }) => ({
      ...item,
      path: orgPath(org.id, page),
      count: access.count(page),
      cap: page === "policy" ? "Org" : undefined,
    }));
}

function SearchLink({ onClick }: { onClick: () => void }) {
  return (
    <button type="button" className="nv find" title="Search" onClick={onClick}>
      <IconSearch size={15} />
      <span className="lb">Search</span>
      <kbd className="key lb">⌘K</kbd>
    </button>
  );
}

function NavLink({
  path,
  name,
  icon,
  count,
  cap,
  at,
  follow,
  onFollow,
}: NavItem & { at: string; follow: Follow; onFollow?: () => void }) {
  return (
    <>
      {cap ? <span className="cap">{cap}</span> : null}
      <a
        className="nv"
        href={path}
        title={name}
        onClick={(event) => {
          follow(path)(event);
          onFollow?.();
        }}
        aria-current={path === at ? "page" : undefined}
      >
        {icon}
        <span className="lb cut">{name}</span>
        {count ? <span className="n">{count}</span> : null}
      </a>
    </>
  );
}

function Strip({
  at,
  you,
  orgs,
  team,
  canStart,
  offered,
  follow,
}: {
  at: string;
  you: string;
  orgs: Org[];
  team: TeamAccess;
  canStart: boolean;
  offered: boolean;
  follow: Follow;
}) {
  const list = useRef<HTMLDivElement>(null);
  useEffect(() => {
    list.current
      ?.querySelector("[aria-current]")
      ?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [at]);
  const scope = (
    id: string,
    to: string,
    name: string,
    says: string,
    picture: ReactNode,
  ) => (
    <a
      key={id}
      className="scope"
      href={to}
      onClick={follow(to)}
      aria-current={id === at ? "true" : undefined}
      aria-label={says}
      title={says}
    >
      {picture}
      <span className="name cut">{name}</span>
    </a>
  );
  const start = offered
    ? "Start or join an org. One matches your email domain"
    : "Start or join an org";
  return (
    <nav className="strip" aria-label="You and your orgs">
      <a className="mark" href="/" onClick={follow("/")} aria-label="Sikemux">
        <img src={logo} alt="" />
      </a>
      <div className="scopes" ref={list}>
        {scope("you", "/", you, "Personal", <Avatar size={30} />)}
        {orgs.length > 0 || canStart ? <hr /> : null}
        {orgs.map((org) => {
          const still = frozen(org) ? `, ${planWord(org, team)}` : "";
          return scope(
            org.id,
            orgPath(org.id),
            org.name,
            org.name + still,
            <span className="pic">
              <OrgAvatar org={org} size={30} />
              {still ? <i className="dot still" /> : null}
            </span>,
          );
        })}
      </div>
      {canStart ? (
        <a
          className="scope add"
          href={START}
          onClick={follow(START)}
          aria-current={at === START ? "true" : undefined}
          aria-label={start}
          title={start}
        >
          <span className="pic">
            <span className="plus">
              <IconPlus size={15} />
            </span>
            {offered ? <i className="dot" /> : null}
          </span>
        </a>
      ) : null}
    </nav>
  );
}
