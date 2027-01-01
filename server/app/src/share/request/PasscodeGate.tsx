import { IconEye, IconEyeOff } from "@shared/ui/Icons";
import { useEffect, useRef, useState } from "react";

import { ShareGate } from "../ShareGate.tsx";
import { countdown, when } from "./words.ts";

/** Counts down to `until`, then says so once. */
export function useCountdown(until: number | null, onEnd: () => void): number {
  const [now, setNow] = useState(() => Date.now());
  const ended = useRef(onEnd);
  useEffect(() => {
    ended.current = onEnd;
  });
  useEffect(() => {
    if (until === null) return;
    const timer = setInterval(() => {
      setNow(Date.now());
      if (Date.now() < until) return;
      clearInterval(timer);
      ended.current();
    }, 1000);
    return () => clearInterval(timer);
  }, [until]);
  return until === null ? 0 : until - Math.min(now, until);
}

export type Lock = { until: number; reason: "passcode" | "rate" };

export function PasscodeGate({
  title,
  sender,
  expiresAt,
  lock,
  wrong,
  failed,
  busy,
  onUnlock,
  onSubmit,
}: {
  title: string;
  sender?: string;
  expiresAt: string;
  lock: Lock | null;
  wrong: boolean;
  /** The passcode never reached the server. */
  failed: boolean;
  busy: boolean;
  /** The wait is over. */
  onUnlock: () => void;
  onSubmit: (passcode: string) => void;
}) {
  const [passcode, setPasscode] = useState("");
  const [visible, setVisible] = useState(false);
  const [changed, setChanged] = useState(false);
  const field = useRef<HTMLInputElement>(null);
  const left = useCountdown(lock?.until ?? null, onUnlock);
  const locked = lock !== null;
  const refused = wrong && !changed && !locked;

  useEffect(() => {
    if (!locked && !busy) field.current?.focus();
    if (wrong) field.current?.select();
  }, [locked, busy, wrong]);

  return (
    <ShareGate
      title={title}
      lede={
        sender
          ? `Shared by ${sender}. Enter the passcode to open it.`
          : "Enter the passcode to open this."
      }
      icon="lock"
      tone={locked ? "amber" : "waiting"}
    >
      <form
        className="rq-pass"
        noValidate
        onSubmit={(event) => {
          event.preventDefault();
          if (busy || locked) return;
          if (!passcode) return field.current?.focus();
          setChanged(false);
          onSubmit(passcode);
        }}
      >
        <label className="rq-sr" htmlFor="rq-passcode">
          Passcode
        </label>
        <span className="rq-pass-field">
          <input
            ref={field}
            id="rq-passcode"
            type={visible ? "text" : "password"}
            placeholder="Passcode"
            maxLength={64}
            autoComplete="off"
            autoCapitalize="off"
            spellCheck={false}
            value={passcode}
            disabled={locked}
            readOnly={busy}
            aria-invalid={refused || undefined}
            aria-describedby="rq-passcode-said"
            onChange={(event) => {
              setPasscode(event.target.value);
              setChanged(true);
            }}
          />
          {locked ? null : (
            <button
              type="button"
              className="rq-icon"
              aria-label={visible ? "Hide passcode" : "Show passcode"}
              onClick={() => setVisible(!visible)}
            >
              {visible ? <IconEyeOff size={17} /> : <IconEye size={17} />}
            </button>
          )}
        </span>
        <button
          type="submit"
          className="rq-btn solid"
          disabled={locked || busy}
          aria-busy={busy}
        >
          {busy ? "Opening…" : "Open"}
        </button>
      </form>
      <p className="rq-pass-said" id="rq-passcode-said" role="alert">
        {locked ? (
          <>
            {lock.reason === "passcode"
              ? "Too many wrong passcodes."
              : "Too many tries."}{" "}
            Try again in{" "}
            <span role="timer" aria-live="off">
              {countdown(left)}
            </span>
            .
          </>
        ) : refused ? (
          "That passcode isn’t right. Check it and try again."
        ) : failed && !changed ? (
          "That didn’t go through. Check your connection and try again."
        ) : null}
      </p>
      <p className="rq-pass-hint">
        No passcode? Ask the sender for it. The link works until{" "}
        {when(expiresAt)}.
      </p>
    </ShareGate>
  );
}
