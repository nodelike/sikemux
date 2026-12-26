import { IconCheck, IconCopy } from "@shared/ui/Icons";
import {
  useEffect,
  useState,
  type ButtonHTMLAttributes,
  type InputHTMLAttributes,
  type KeyboardEvent,
  type ReactNode,
} from "react";

import { useToast } from "./toast.tsx";

type Look = {
  primary?: boolean;
  quiet?: boolean;
  bad?: boolean;
  small?: boolean;
};

export function Btn({
  primary,
  quiet,
  bad,
  small,
  busy,
  className,
  disabled,
  ...props
}: ButtonHTMLAttributes<HTMLButtonElement> & Look & { busy?: boolean }) {
  return (
    <button
      type="button"
      className={btnClass({ primary, quiet, bad, small, className })}
      aria-busy={busy || undefined}
      disabled={disabled || busy}
      {...props}
    />
  );
}

/** For a link that looks like a button. */
export function btnClass({
  primary,
  quiet,
  bad,
  small,
  className,
}: Look & { className?: string }): string {
  return [
    "btn",
    primary && "primary",
    quiet && "quiet",
    bad && "bad",
    small && "small",
    className,
  ]
    .filter(Boolean)
    .join(" ");
}

/** A button that reads as text. */
export function Txt({
  bad,
  ...props
}: ButtonHTMLAttributes<HTMLButtonElement> & { bad?: boolean }) {
  return (
    <button type="button" className={bad ? "txt bad" : "txt"} {...props} />
  );
}

export function Field(props: InputHTMLAttributes<HTMLInputElement>) {
  return <input className="field" {...props} />;
}

/** A field under its name. */
export function Labelled({
  name,
  group,
  children,
}: {
  name: ReactNode;
  /** For several controls at once: a label would press the first of them. */
  group?: boolean;
  children: ReactNode;
}) {
  const Tag = group ? "div" : "label";
  return (
    <Tag className="label">
      {name}
      {children}
    </Tag>
  );
}

export function Switch({
  label,
  on,
  disabled,
  onChange,
}: {
  label: string;
  on: boolean;
  disabled?: boolean;
  onChange: (on: boolean) => void;
}) {
  return (
    <button
      type="button"
      role="switch"
      className="switch"
      aria-label={label}
      aria-checked={on}
      disabled={disabled}
      onClick={() => onChange(!on)}
    />
  );
}

type Options<Value extends string> = {
  label: string;
  options: { value: Value; name: ReactNode; detail?: ReactNode }[];
  value: Value;
  disabled?: boolean;
  onChange: (value: Value) => void;
};

/** Arrow keys move along the radios of a group, choosing as they go. */
export function moveRadio(event: KeyboardEvent<HTMLElement>) {
  const step = { ArrowDown: 1, ArrowRight: 1, ArrowUp: -1, ArrowLeft: -1 }[
    event.key
  ];
  if (!step) return;
  event.preventDefault();
  const all = [
    ...event.currentTarget.querySelectorAll<HTMLElement>(
      "[role=radio]:not(:disabled, [aria-disabled=true])",
    ),
  ];
  const next =
    all[
      (all.indexOf(document.activeElement as HTMLElement) + step + all.length) %
        all.length
    ];
  next?.focus();
  next?.click();
}

/** A few short choices side by side. */
export function Segmented<Value extends string>({
  label,
  options,
  value,
  disabled,
  fit,
  onChange,
}: Options<Value> & { fit?: boolean }) {
  return (
    <div
      className={fit ? "segmented fit" : "segmented"}
      role="radiogroup"
      aria-label={label}
      onKeyDown={moveRadio}
    >
      {options.map((option) => (
        <button
          key={option.value}
          type="button"
          role="radio"
          aria-disabled={disabled || undefined}
          aria-checked={option.value === value}
          tabIndex={option.value === value ? 0 : -1}
          onClick={() => {
            if (!disabled && option.value !== value) onChange(option.value);
          }}
        >
          {option.name}
        </button>
      ))}
    </div>
  );
}

/** Choices that each need a line of explanation. */
export function Choices<Value extends string>({
  label,
  options,
  value,
  disabled,
  onChange,
}: Options<Value>) {
  return (
    <div
      className="choices"
      role="radiogroup"
      aria-label={label}
      onKeyDown={moveRadio}
    >
      {options.map((option) => (
        <button
          key={option.value}
          type="button"
          role="radio"
          aria-disabled={disabled || undefined}
          aria-checked={option.value === value}
          tabIndex={option.value === value ? 0 : -1}
          onClick={() => {
            if (!disabled && option.value !== value) onChange(option.value);
          }}
        >
          <b>{option.name}</b>
          {option.detail ? <small>{option.detail}</small> : null}
        </button>
      ))}
    </div>
  );
}

export function CopyButton({ label, text }: { label: string; text: string }) {
  const [copied, setCopied] = useState(false);
  const say = useToast();
  useEffect(() => {
    if (!copied) return;
    const timer = setTimeout(() => setCopied(false), 1600);
    return () => clearTimeout(timer);
  }, [copied]);
  return (
    <button
      type="button"
      className="icon-btn"
      aria-label={copied ? "Copied" : label}
      onClick={() => {
        navigator.clipboard.writeText(text).then(
          () => setCopied(true),
          () => say("Couldn't copy. Select the text and copy it yourself."),
        );
      }}
    >
      {copied ? <IconCheck size={15} /> : <IconCopy size={15} />}
    </button>
  );
}

/** Words to copy exactly, such as a DNS record or a link. */
export function CopyBox({
  lines,
}: {
  lines: { name?: string; text: string; copy: string }[];
}) {
  return (
    <div className="record">
      {lines.map(({ name, text, copy }) => (
        <div key={copy}>
          <span>{name}</span>
          <code>{text}</code>
          <CopyButton label={copy} text={text} />
        </div>
      ))}
    </div>
  );
}
