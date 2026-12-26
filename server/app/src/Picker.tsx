import { useState, type ReactNode } from "react";

import { problemText } from "./api.ts";
import { Btn, Modal, Problem, Row, Rows, SearchBar } from "./kit/index.ts";

export type Pick = {
  id: string;
  lead: ReactNode;
  name: string;
  detail?: string;
};

/** Adds people to a group, or a person to groups, one at a time. */
export function Picker({
  title,
  find,
  picks,
  none,
  add,
  onClose,
}: {
  title: string;
  /** What its search box looks for. */
  find: string;
  picks: Pick[];
  /** Said when there is nobody and nothing left to add. */
  none: string;
  add: (id: string) => Promise<void>;
  onClose: () => void;
}) {
  const [query, setQuery] = useState("");
  const [adding, setAdding] = useState<string>();
  const [problem, setProblem] = useState<string>();
  const wanted = query.trim().toLowerCase();
  const shown = picks.filter(({ name }) => name.toLowerCase().includes(wanted));
  return (
    <Modal
      title={title}
      busy={adding !== undefined}
      onClose={onClose}
      foot={
        <Btn primary disabled={adding !== undefined} onClick={onClose}>
          Done
        </Btn>
      }
    >
      <SearchBar label={find} value={query} onChange={setQuery} />
      {shown.length ? (
        <Rows>
          {shown.map(({ id, lead, name, detail }) => (
            <Row
              key={id}
              lead={lead}
              name={name}
              detail={detail}
              end={
                <Btn
                  small
                  aria-label={`Add ${name}`}
                  busy={adding === id}
                  disabled={adding !== undefined}
                  onClick={() => {
                    setAdding(id);
                    setProblem(undefined);
                    add(id)
                      .catch((error: unknown) =>
                        setProblem(`${problemText(error)} Nothing changed.`),
                      )
                      .finally(() => setAdding(undefined));
                  }}
                >
                  Add
                </Btn>
              }
            />
          ))}
        </Rows>
      ) : (
        <p className="hint">{picks.length ? "Nothing matches." : none}</p>
      )}
      <Problem>{problem}</Problem>
    </Modal>
  );
}
