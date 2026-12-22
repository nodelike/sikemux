import { IconEye, IconEyeOff } from "@shared/ui/Icons";
import { useState } from "react";

export function PasswordField({
  value,
  onChange,
  autoComplete,
  label = "Password",
  bad,
}: {
  value: string;
  onChange: (value: string) => void;
  autoComplete: string;
  label?: string;
  bad?: boolean;
}) {
  const [shown, setShown] = useState(false);
  return (
    <label className={bad ? "gf bad" : "gf"}>
      {label ? <span>{label}</span> : null}
      <span className="gfi">
        <input
          type={shown ? "text" : "password"}
          value={value}
          onChange={(event) => onChange(event.target.value)}
          autoComplete={autoComplete}
          aria-label={label || "Password"}
          autoFocus
          required
        />
        <button
          type="button"
          onClick={() => setShown((was) => !was)}
          aria-label={shown ? "Hide password" : "Show password"}
        >
          {shown ? <IconEyeOff size={15} /> : <IconEye size={15} />}
        </button>
      </span>
    </label>
  );
}

/** Six tiles under one real input, so typing, pasting and the browser's code autofill all work. */
export function CodeEntry({
  code,
  onChange,
  disabled,
  failed,
}: {
  code: string;
  onChange: (code: string) => void;
  disabled: boolean;
  failed: boolean;
}) {
  const [focused, setFocused] = useState(true);
  return (
    <label className={`tiles${failed ? " bad" : ""}${disabled ? " off" : ""}`}>
      {Array.from({ length: 6 }, (_, index) => (
        <span
          key={index}
          className={
            focused && !disabled && index === Math.min(code.length, 5)
              ? "cur"
              : undefined
          }
        >
          {code[index] ?? ""}
        </span>
      ))}
      <input
        value={code}
        onChange={(event) =>
          onChange(event.target.value.replace(/\D/g, "").slice(0, 6))
        }
        onFocus={() => setFocused(true)}
        onBlur={() => setFocused(false)}
        inputMode="numeric"
        autoComplete="one-time-code"
        aria-label="Six digit code"
        maxLength={6}
        disabled={disabled}
        autoFocus
      />
    </label>
  );
}
