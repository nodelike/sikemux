import type { ReactNode } from "react";

import mark from "../../../brand/mark/mark-purple.svg";
import "./gate.css";

/** One layout for every standalone page outside the rail. */
export function Gate({
  title,
  lede,
  waiting,
  back,
  say,
  foot = true,
  children,
}: {
  title: ReactNode;
  lede?: ReactNode;
  waiting?: boolean;
  back?: ReactNode;
  say?: ReactNode;
  foot?: boolean | ReactNode;
  children?: ReactNode;
}) {
  return (
    <div className="gt">
      <div className="gtop">{back ?? null}</div>
      <main className={waiting ? "gin waiting" : "gin"}>
        <img className="gmark" src={mark} alt="" />
        <h1>{title}</h1>
        {lede ? <p className="gl">{lede}</p> : null}
        <div className="gb">{children}</div>
        {say ? <p className="gs">{say}</p> : null}
      </main>
      {foot === false ? (
        <div className="gfoot" />
      ) : (
        <footer className="gfoot">{foot === true ? <Foot /> : foot}</footer>
      )}
    </div>
  );
}

export function GateActions({ children }: { children?: ReactNode }) {
  return <div className="gdo">{children}</div>;
}

export function GateFacts({
  items,
}: {
  items: {
    key: string;
    icon?: ReactNode;
    title: ReactNode;
    detail?: ReactNode;
  }[];
}) {
  return (
    <ul className="gfacts">
      {items.map((item) => (
        <li key={item.key}>
          {item.icon}
          <span>
            <b>{item.title}</b>
            {item.detail ? <small>{item.detail}</small> : null}
          </span>
        </li>
      ))}
    </ul>
  );
}

export function GateWho({
  lead,
  name,
  detail,
  action,
}: {
  lead: ReactNode;
  name: ReactNode;
  detail?: ReactNode;
  action?: ReactNode;
}) {
  return (
    <div className="gwho">
      {lead}
      <span className="gwho-tx">
        <b>{name}</b>
        {detail ? <small>{detail}</small> : null}
      </span>
      {action}
    </div>
  );
}

export function Foot() {
  return (
    <>
      <b>Sikemux</b>
      <a href="https://sikemux.com/privacy">Privacy</a>
      <a href="https://sikemux.com/terms">Terms</a>
    </>
  );
}

export function Loading({ title = "Loading…" }: { title?: string }) {
  return <Gate title={title} waiting foot={false} />;
}
