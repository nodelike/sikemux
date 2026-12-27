import { IconPlus, IconSearch, IconUsers } from "@shared/ui/Icons";
import type { Org } from "@sikemux/protocol";
import {
  useDeferredValue,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type KeyboardEvent,
  type ReactNode,
} from "react";
import { createPortal } from "react-dom";

import { Avatar, OrgAvatar } from "./Avatar.tsx";
import { useClient } from "./client.ts";
import { Txt } from "./kit/index.ts";
import { APPS, HOSTS, orgPath, START } from "./navigation.ts";
import { runs, useLoad } from "./orgs.ts";
import { MemberAvatar, nameOf } from "./Seats.tsx";
import type { NavItem } from "./Shell.tsx";

type Hit = { to: string; name: string; kind: string; icon: ReactNode };

const SHOWN = 40;

/** Finds a page, a person, a group or another org, and goes there. */
export function Palette({
  items,
  org,
  orgs,
  canStart,
  go,
  onClose,
}: {
  items: NavItem[];
  org?: Org;
  orgs: Org[];
  canStart: boolean;
  go: (to: string) => void;
  onClose: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const list = useId();
  const client = useClient();
  const [query, setQuery] = useState("");
  const wanted = useDeferredValue(query.trim().toLowerCase());
  const [picked, setPicked] = useState(0);
  const { data, problem, again } = useLoad(async () => {
    if (!org) return undefined;
    const routes = await client("search this org");
    const [{ members }, { teams }] = await Promise.all([
      routes.listOrgMembers(org.id),
      routes.listOrgTeams(org.id),
    ]);
    return { members, teams };
  }, org?.id ?? "");
  useLayoutEffect(() => {
    const element = dialog.current;
    element?.showModal();
    return () => element?.close();
  }, []);

  const page = (to: string, name: string, icon: ReactNode): Hit => ({
    to,
    name,
    icon,
    kind: "Page",
  });
  const found = (all: Hit[]) =>
    all.filter(({ name }) => name.toLowerCase().includes(wanted));
  const pages = found([
    ...items.flatMap((item) => [
      page(item.path, item.name, item.icon),
      ...(item.path === HOSTS
        ? [page(APPS, "Phones & apps", item.icon)]
        : org && item.path === orgPath(org.id)
          ? [
              page(orgPath(org.id, "people", "groups"), "Groups", item.icon),
              ...(runs(org)
                ? [
                    page(
                      orgPath(org.id, "people", "invites"),
                      "Invites",
                      item.icon,
                    ),
                  ]
                : []),
            ]
          : []),
    ]),
  ]);
  const inside = org
    ? found([
        ...(data?.teams ?? []).map((team) => ({
          to: orgPath(org.id, "people", "groups", team.id),
          name: team.name,
          kind: "Group",
          icon: <IconUsers size={15} />,
        })),
        ...(data?.members ?? []).map((member) => ({
          to: orgPath(org.id, "people", "m", member.id),
          name: nameOf(member),
          kind: "Person",
          icon: <MemberAvatar member={member} size={20} />,
        })),
      ]).slice(0, SHOWN)
    : [];
  const elsewhere = found([
    ...(org
      ? [
          {
            to: "/",
            name: "Personal",
            kind: "Switch",
            icon: <Avatar size={20} />,
          },
        ]
      : []),
    ...orgs
      .filter((each) => each.id !== org?.id)
      .map((each) => ({
        to: orgPath(each.id),
        name: each.name,
        kind: "Switch",
        icon: <OrgAvatar org={each} size={20} />,
      })),
    ...(canStart
      ? [page(START, "Start or join an org", <IconPlus size={15} />)]
      : []),
  ]);
  const hits = [...pages, ...inside, ...elsewhere];
  const at = Math.min(picked, hits.length - 1);
  useEffect(() => {
    dialog.current
      ?.querySelector("[aria-selected=true]")
      ?.scrollIntoView({ block: "nearest" });
  }, [at]);

  const open = (hit: Hit | undefined) => {
    if (!hit) return;
    onClose();
    go(hit.to);
  };
  const onKeyDown = (event: KeyboardEvent) => {
    const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
    if (step && hits.length) {
      event.preventDefault();
      setPicked((at + step + hits.length) % hits.length);
    } else if (event.key === "Enter") {
      event.preventDefault();
      open(hits[at]);
    }
  };
  return createPortal(
    <dialog
      ref={dialog}
      className="modal palette"
      aria-label="Search"
      onCancel={(event) => {
        event.preventDefault();
        onClose();
      }}
      onPointerDown={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <label className="find">
        <IconSearch size={16} />
        <input
          autoFocus
          role="combobox"
          aria-expanded="true"
          aria-controls={list}
          aria-activedescendant={hits.length ? `${list}-${at}` : undefined}
          aria-label="Search"
          placeholder={
            org ? "Find a page, person or group" : "Find a page or an org"
          }
          autoComplete="off"
          spellCheck={false}
          value={query}
          onChange={(event) => {
            setQuery(event.target.value);
            setPicked(0);
          }}
          onKeyDown={onKeyDown}
        />
      </label>
      <div className="hits" role="listbox" id={list} aria-label="Results">
        {hits.map((hit, index) => (
          <button
            key={`${hit.kind} ${hit.to}`}
            id={`${list}-${index}`}
            type="button"
            role="option"
            tabIndex={-1}
            aria-selected={index === at}
            onPointerMove={() => setPicked(index)}
            onClick={() => open(hit)}
          >
            <span className="pic">{hit.icon}</span>
            <span className="cut">{hit.name}</span>
            <small>{hit.kind}</small>
          </button>
        ))}
        {hits.length ? null : (
          <p className="none">Nothing matches. Try a shorter word.</p>
        )}
        {problem ? (
          <p className="none" role="alert">
            People and groups didn&apos;t load.{" "}
            <Txt onClick={again}>Try again</Txt>
          </p>
        ) : null}
      </div>
    </dialog>,
    document.body,
  );
}
