import { IconCircleCheck, IconClose } from "@shared/ui/Icons";
import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { createPortal } from "react-dom";

import { Txt } from "./controls.tsx";

type Note = { id: number; text: string; undo?: () => Promise<void> };
type Say = (text: string, undo?: () => Promise<void>) => void;

const ToastContext = createContext<Say>(() => undefined);

/** Says, at the foot of the window, what just changed, with Undo when it can be taken back. */
export function useToast(): Say {
  return useContext(ToastContext);
}

export function Toasts({ children }: { children: ReactNode }) {
  const [note, setNote] = useState<Note>();
  const next = useRef(0);
  useEffect(() => {
    if (!note) return;
    const timer = setTimeout(() => setNote(undefined), 6000);
    return () => clearTimeout(timer);
  }, [note]);
  const say = useCallback<Say>(
    (text, undo) => setNote({ id: ++next.current, text, undo }),
    [],
  );
  return (
    <ToastContext value={say}>
      {children}
      {note
        ? createPortal(
            <Toast key={note.id} note={note} done={() => setNote(undefined)} />,
            document.body,
          )
        : null}
    </ToastContext>
  );
}

function Toast({ note, done }: { note: Note; done: () => void }) {
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const undo = async () => {
    if (!note.undo) return;
    setBusy(true);
    try {
      await note.undo();
      done();
    } catch {
      setFailed(true);
      setBusy(false);
    }
  };
  return (
    <div className={failed ? "toast bad" : "toast"} role="status">
      {failed ? <IconClose size={17} /> : <IconCircleCheck size={17} />}
      <span>{failed ? "Undo didn't go through" : note.text}</span>
      {note.undo ? (
        <Txt onClick={() => void undo()} disabled={busy}>
          {failed ? "Try again" : "Undo"}
        </Txt>
      ) : null}
    </div>
  );
}
