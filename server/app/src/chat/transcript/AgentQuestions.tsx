import { AgentMark } from "../agents/AgentMark";
import type { AgentLetter } from "@shared/wire.generated";

/** A question as it reads once answered: who asked, its words, and the answer in one line. */
export function AnsweredQuestion({ letter }: { letter: AgentLetter }) {
  return (
    <>
      <div className="chat-ask-who">
        <AgentMark type={letter.cli} size={16} />
        <span>
          <b>{letter.name}</b> asked you
        </span>
      </div>
      <div className="chat-ask-text">{letter.question}</div>
      <div className="chat-ask-answered">
        <span>You answered:</span>{" "}
        <span className="chat-ask-answer">{letter.text}</span>
      </div>
    </>
  );
}
