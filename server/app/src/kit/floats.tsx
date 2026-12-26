import { IconCheck, IconChevron, IconClose, IconMore } from "@shared/ui/Icons";
import {
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type KeyboardEvent,
  type ReactNode,
  type SyntheticEvent,
} from "react";
import { createPortal } from "react-dom";

import { Btn } from "./controls.tsx";
import { Problem } from "./page.tsx";

export type MenuOption = {
  key: string;
  name: ReactNode;
  icon?: ReactNode;
  detail?: ReactNode;
  chosen?: boolean;
  bad?: boolean;
  disabled?: boolean;
  choose: () => void;
};

/** Hangs a menu from its button, on whichever side of it there is room. */
function hang(menu: HTMLElement, button: HTMLElement) {
  const from = button.getBoundingClientRect();
  const { width, height } = menu.getBoundingClientRect();
  const right = from.left + from.width / 2 > innerWidth / 2;
  const left = right ? from.right - width : from.left;
  const below = from.bottom + 6;
  menu.style.left = `${Math.min(Math.max(8, left), innerWidth - width - 8)}px`;
  menu.style.top = `${below + height > innerHeight - 8 ? Math.max(8, from.top - height - 6) : below}px`;
}

/** A menu hung from a button, closed by Escape, a click elsewhere or a choice. */
function Menu({
  label,
  className,
  trigger,
  options,
  disabled,
}: {
  label: string;
  className: string;
  trigger: ReactNode;
  options: MenuOption[];
  disabled?: boolean;
}) {
  const [open, setOpen] = useState(false);
  const menu = useRef<HTMLDivElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  const items = () => [
    ...(menu.current?.querySelectorAll<HTMLElement>(
      "[role^=menuitem]:not(:disabled)",
    ) ?? []),
  ];
  useLayoutEffect(() => {
    if (!open || !menu.current || !button.current) return;
    menu.current.showPopover();
    hang(menu.current, button.current);
    const all = items();
    (all.find((item) => item.ariaChecked === "true") ?? all[0])?.focus({
      preventScroll: true,
    });
  }, [open]);
  useEffect(() => {
    if (!open) return;
    const away = (event: Event) => {
      const at = event.target as Node;
      if (!menu.current?.contains(at) && !button.current?.contains(at))
        setOpen(false);
    };
    const shut = () => setOpen(false);
    addEventListener("pointerdown", away);
    addEventListener("scroll", away, true);
    addEventListener("resize", shut);
    return () => {
      removeEventListener("pointerdown", away);
      removeEventListener("scroll", away, true);
      removeEventListener("resize", shut);
    };
  }, [open]);
  const close = () => {
    setOpen(false);
    button.current?.focus();
  };
  const onKeyDown = (event: KeyboardEvent) => {
    if (!open) {
      if (event.key === "ArrowDown") {
        event.preventDefault();
        setOpen(true);
      }
      return;
    }
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      close();
      return;
    }
    if (event.key === "Tab") {
      setOpen(false);
      return;
    }
    const all = items();
    const at = all.indexOf(document.activeElement as HTMLElement);
    const to = {
      ArrowDown: (at + 1) % all.length,
      ArrowUp: (at - 1 + all.length) % all.length,
      Home: 0,
      End: all.length - 1,
    }[event.key];
    if (to === undefined) return;
    event.preventDefault();
    all[to]?.focus();
  };
  const choices = options.some((option) => option.chosen !== undefined);
  return (
    <span onKeyDown={onKeyDown}>
      <button
        ref={button}
        type="button"
        className={className}
        aria-label={label}
        aria-haspopup="menu"
        aria-expanded={open}
        disabled={disabled}
        onClick={() => setOpen(!open)}
      >
        {trigger}
      </button>
      {open ? (
        <div ref={menu} className="menu" role="menu" popover="manual">
          {options.map((option) => (
            <button
              key={option.key}
              type="button"
              tabIndex={-1}
              className={option.bad ? "bad" : undefined}
              role={choices ? "menuitemradio" : "menuitem"}
              aria-checked={choices ? (option.chosen ?? false) : undefined}
              disabled={option.disabled}
              onClick={() => {
                close();
                option.choose();
              }}
            >
              {option.icon}
              <span className="words">
                {option.name}
                {option.detail ? <small>{option.detail}</small> : null}
              </span>
              {option.chosen ? (
                <IconCheck size={14} className="s tick" />
              ) : null}
            </button>
          ))}
        </div>
      ) : null}
    </span>
  );
}

/** What can be done to a row, behind its three dots. */
export function ActionMenu({
  label,
  options,
  disabled,
}: {
  label: string;
  options: MenuOption[];
  disabled?: boolean;
}) {
  return (
    <Menu
      label={label}
      className="icon-btn"
      trigger={<IconMore size={16} />}
      options={options}
      disabled={disabled}
    />
  );
}

/** One choice out of a few, showing the one in force. */
export function Select({
  label,
  options,
  disabled,
}: {
  label: string;
  options: MenuOption[];
  disabled?: boolean;
}) {
  const chosen = options.find((option) => option.chosen);
  return (
    <Menu
      label={label}
      className="select"
      trigger={
        <>
          <span className="cut">{chosen?.name ?? label}</span>
          <IconChevron size={14} className="turn" />
        </>
      }
      options={options}
      disabled={disabled}
    />
  );
}

const FIRST =
  ".body :is(input, textarea, [aria-checked='true']):not(:disabled)";

/** Opens a native dialog while it is mounted. */
function useOpen(first: string) {
  const dialog = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const element = dialog.current;
    if (!element) return;
    element.showModal();
    (
      element.querySelector<HTMLElement>(first) ??
      element.querySelector<HTMLElement>("footer button:not(:disabled)")
    )?.focus();
    return () => element.close();
  }, [first]);
  return dialog;
}

/** A window over the page. Escape, Close and a click outside call `onClose`, unless it is busy. */
export function Modal({
  id,
  title,
  wide,
  busy,
  foot,
  onClose,
  onSubmit,
  children,
}: {
  id?: string;
  title: ReactNode;
  wide?: boolean;
  busy?: boolean;
  foot?: ReactNode;
  onClose: () => void;
  onSubmit?: () => void;
  children?: ReactNode;
}) {
  const dialog = useOpen(FIRST);
  const heading = useId();
  const leave = () => {
    if (!busy) onClose();
  };
  return createPortal(
    <dialog
      ref={dialog}
      id={id}
      className={wide ? "modal wide" : "modal"}
      aria-labelledby={heading}
      onCancel={(event: SyntheticEvent) => {
        event.preventDefault();
        leave();
      }}
      onPointerDown={(event) => {
        if (event.target === event.currentTarget) leave();
      }}
    >
      <form
        onSubmit={(event) => {
          event.preventDefault();
          event.stopPropagation();
          if (!busy) onSubmit?.();
        }}
      >
        <header>
          <h2 id={heading}>{title}</h2>
          <button
            type="button"
            className="icon-btn"
            aria-label="Close"
            disabled={busy}
            onClick={leave}
          >
            <IconClose size={15} />
          </button>
        </header>
        <div className="body">{children}</div>
        {foot ? <footer>{foot}</footer> : null}
      </form>
    </dialog>,
    document.body,
  );
}

/** A panel along one edge, for reading or changing one thing without leaving the page. */
export function Drawer({
  title,
  side = "right",
  foot,
  onClose,
  children,
}: {
  title: ReactNode;
  side?: "left" | "right";
  foot?: ReactNode;
  onClose: () => void;
  children?: ReactNode;
}) {
  const dialog = useOpen(".body [aria-current], .body :is(input, button, a)");
  const heading = useId();
  return createPortal(
    <dialog
      ref={dialog}
      className={side === "left" ? "drawer left" : "drawer"}
      aria-labelledby={heading}
      onCancel={(event: SyntheticEvent) => {
        event.preventDefault();
        onClose();
      }}
      onPointerDown={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <header>
        <h2 id={heading}>{title}</h2>
        <button
          type="button"
          className="icon-btn"
          aria-label="Close"
          onClick={onClose}
        >
          <IconClose size={15} />
        </button>
      </header>
      <div className="body">{children}</div>
      {foot ? <footer>{foot}</footer> : null}
    </dialog>,
    document.body,
  );
}

/** Asks before an action, and stays open with the problem if it fails. */
export function Confirm({
  id,
  title,
  children,
  problem,
  busy,
  label,
  keep = "Cancel",
  danger,
  unchanged,
  onCancel,
  onConfirm,
}: {
  id?: string;
  title?: ReactNode;
  children: ReactNode;
  problem?: string;
  busy: boolean;
  label: string;
  /** What the way out says, where "Cancel" could mean the deed itself. */
  keep?: string;
  danger?: boolean;
  unchanged?: boolean;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  return (
    <Modal
      id={id}
      title={title ?? label}
      busy={busy}
      onClose={onCancel}
      onSubmit={unchanged ? undefined : onConfirm}
      foot={
        <>
          <Btn quiet onClick={onCancel} disabled={busy} autoFocus={danger}>
            {keep}
          </Btn>
          <Btn
            type="submit"
            primary
            bad={danger}
            busy={busy}
            disabled={unchanged}
          >
            {label}
          </Btn>
        </>
      }
    >
      {children}
      <Problem>{problem}</Problem>
    </Modal>
  );
}
