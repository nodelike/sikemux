import { createContext, useContext, useMemo, type ReactNode } from "react";
import { CopyButton } from "../ui/CopyButton";
import { FileIcon } from "../files/FileIcon";
import { Markdown, MarkdownBlocks, type MarkdownComponents } from "./Markdown";
import { warmMarkdown } from "./useMarkdownBlocks";
import { tableSource } from "../../shared/markdown/tableSource";
import type { MarkdownOptions, MdElement } from "@shared/markdown/types";
import { fencedDiff } from "../../shared/chat/diff";
import {
  CodeTokens,
  fenceLanguage,
  useCodeTokens,
  useDiffTokens,
} from "../code/codeHighlight";
import { localImagePath } from "../../shared/lib/imagePaths";
import { useImagePreview } from "../files/imagePreview";
import { ChatFileRef, useFileRef } from "../files/FileRef";
import {
  cutLongBlocks,
  cutLongText,
  showRestLabel,
  useLongTextFold,
} from "../../shared/chat/longText";
import { openLink } from "../transcript/chatAgent";
import { WHY_URI, whyChip } from "../../shared/chat/why";
import type { WhyChip } from "@shared/wire.generated";
import { WhyChipLabel } from "../transcript/WhyChip";
import { ChatImage } from "../files/ChatImage";
import { DiffText } from "../tools/DiffView";
import { decodedFenceName } from "../../shared/chat/transcript";

/** A link made from a name the message only mentioned: written plainly, or between backticks. */
type PathGuess = "text" | "code";

/* An agent writes an attached file back as a link to it. A picture beats its
   percent-encoded name, so show the picture whenever we can read it.

   A name the message only mentioned in passing arrives here too, marked as a
   guess. It is a file when the project has one by that name, and the words the
   agent wrote when it has not. */
function ChatLink({
  href,
  guess,
  children,
}: {
  href: string;
  guess?: PathGuess;
  children?: ReactNode;
}) {
  const whyChips = useContext(WhyChipsContext);
  const imagePath = localImagePath(href);
  const preview = useImagePreview(guess ? null : imagePath);
  const file = useFileRef(href);
  if (href.startsWith(WHY_URI)) {
    const chip = whyChip(whyChips, href);
    return chip ? <WhyChipLabel chip={chip} /> : null;
  }
  if (preview && imagePath) return <ChatImage src={preview} path={imagePath} />;
  if (file)
    return (
      <ChatFileRef
        refers={file.ref}
        state={file.state}
        label={children}
        className={
          guess === "code" ? "chat-file-ref code" : "chat-file-ref link"
        }
      />
    );
  if (guess === "code") return <code>{children}</code>;
  if (guess === "text") return <>{children}</>;
  return (
    <a
      href={href}
      onClick={(event) => {
        event.preventDefault();
        if (href) openLink(href);
      }}
    >
      {children}
    </a>
  );
}

function ChatFence({ lang: info, text }: { lang?: string; text: string }) {
  const className = info ? `language-${info}` : undefined;
  const patch = useMemo(
    () => (text ? fencedDiff(text, info) : null),
    [text, info],
  );
  const tokens = useCodeTokens(text, patch ? null : fenceLanguage(info));
  // A patch in a fence is coloured the way the one in a tool call is, which
  // only happens at all when the fence says what file it is a patch to.
  const patchColours = useDiffTokens(patch, info);
  return (
    <pre>
      <CodeTitle info={info} text={text} />
      {patch ? (
        <code className={`${className ?? ""} chat-code-diff`}>
          {patch.map((line, index) => (
            <span
              className={`chat-diff-line${line.sign === "+" ? " add" : line.sign === "-" ? " del" : ""}`}
              key={index}
            >
              <span className="chat-diff-sign">{line.sign}</span>
              <DiffText line={line} tokens={patchColours?.get(line)} />
            </span>
          ))}
        </code>
      ) : tokens ? (
        <code className={className}>
          <CodeTokens lines={tokens} />
        </code>
      ) : (
        <code className={className}>{text}</code>
      )}
    </pre>
  );
}

/* A fence says what file it quotes, when it says anything at all. The name is
   the file itself where the project has one; a bare language name is not. */
function CodeTitle({ info, text }: { info?: string; text: string }) {
  const name = info ? decodedFenceName(info) : "";
  const file = useFileRef(name || undefined);
  return (
    <span className="chat-code-title">
      {file ? (
        <ChatFileRef
          refers={file.ref}
          state={file.state}
          label={name}
          size={16}
        />
      ) : (
        name && (
          <span className="chat-code-name">
            <FileIcon name={name} size={14} />
            {name}
          </span>
        )
      )}
      <CopyButton
        className="chat-code-copy"
        value={text.replace(/\n$/, "")}
        label="code"
        size={12}
      />
    </span>
  );
}

function ChatTable({
  children,
  table,
}: {
  children?: ReactNode;
  table: Extract<MdElement, { t: "table" }>;
}) {
  const source = useMemo(() => tableSource(table), [table]);
  return (
    <div className="chat-table-frame">
      <div className="chat-table">
        <table>{children}</table>
      </div>
      <CopyButton
        className="chat-table-copy"
        value={source}
        label="table"
        size={12}
      />
    </div>
  );
}

/* Whether the file a name points at is really there is settled when its link is drawn. */
function ChatPath({
  href,
  code,
  children,
}: {
  href: string;
  code: boolean;
  children: ReactNode;
}) {
  return (
    <ChatLink href={href} guess={code ? "code" : "text"}>
      {children}
    </ChatLink>
  );
}

const markdownComponents: MarkdownComponents = {
  link: ChatLink,
  fence: ChatFence,
  table: ChatTable,
  path: ChatPath,
};

/** The `why` links the core checked in the answer being drawn. */
export const WhyChipsContext = createContext<WhyChip[]>([]);

/** What each chip a sent message's draft wrote says, by the words it stands for in the text. */
export const SentChipsContext = createContext<ReadonlyMap<string, string>>(
  new Map(),
);

/* A run of a person's text, with the chips their draft wrote in it drawn over those words. */
function SentText({ text }: { text: string }) {
  const chips = useContext(SentChipsContext);
  const pieces: ReactNode[] = [];
  let rest = text;
  for (;;) {
    let next: { at: number; written: string } | undefined;
    for (const written of chips.keys()) {
      const at = rest.indexOf(written);
      if (at < 0) continue;
      if (
        !next ||
        at < next.at ||
        (at === next.at && written.length > next.written.length)
      )
        next = { at, written };
    }
    if (!next) break;
    if (next.at) pieces.push(rest.slice(0, next.at));
    pieces.push(
      <span key={pieces.length} className="chat-sent-chip">
        {chips.get(next.written)}
      </span>,
    );
    rest = rest.slice(next.at + next.written.length);
  }
  pieces.push(rest);
  return <>{pieces}</>;
}

const typedComponents: MarkdownComponents = {
  ...markdownComponents,
  text: SentText,
};
const AGENT_MARKDOWN: MarkdownOptions = {
  gfm: true,
  htmlAsText: false,
  fileLinks: true,
  filePaths: true,
  references: true,
};
/* What a person typed shows its markup as the characters they typed. */
const TYPED_MARKDOWN: MarkdownOptions = {
  gfm: true,
  htmlAsText: true,
  fileLinks: true,
  filePaths: true,
  references: true,
};

/** Reads finished texts ahead of the transcript drawing them, in the folded form it first shows, in the order given. */
export function warmChatMarkdown(
  texts: readonly { text: string; typed: boolean }[],
): Promise<void> {
  return warmMarkdown(
    texts.map(({ text, typed }) => ({
      text: cutLongText(text)?.head ?? text,
      options: typed ? TYPED_MARKDOWN : AGENT_MARKDOWN,
    })),
  );
}

function LiveMarkdown({
  text,
  live,
  typed = false,
}: {
  text: string;
  live: boolean;
  typed?: boolean;
}) {
  return (
    <Markdown
      text={text}
      options={typed ? TYPED_MARKDOWN : AGENT_MARKDOWN}
      live={live}
      components={typed ? typedComponents : markdownComponents}
    />
  );
}

/** The core's tree of an answer, folded as its text would be. */
function TreeMarkdown({
  id,
  tree,
  live,
}: {
  id: string;
  tree: MdElement[];
  live: boolean;
}) {
  const { folds, expand } = useLongTextFold(id, "", live);
  const cut = useMemo(
    () => (folds ? cutLongBlocks(tree) : null),
    [folds, tree],
  );
  return (
    <>
      <MarkdownBlocks
        blocks={cut?.blocks ?? tree}
        components={markdownComponents}
      />
      {cut && (
        <button type="button" className="chat-show-rest" onClick={expand}>
          {showRestLabel(cut.hidden)}
        </button>
      )}
    </>
  );
}

export function FoldedMarkdown({
  id,
  text,
  live,
  typed = false,
  tree,
}: {
  id: string;
  text: string;
  live: boolean;
  typed?: boolean;
  /** The core's tree of the text, which nothing here needs to read again. */
  tree?: MdElement[];
}) {
  const { cut, expand } = useLongTextFold(id, tree ? "" : text, live);
  if (tree) return <TreeMarkdown id={id} tree={tree} live={live} />;
  if (!cut) return <LiveMarkdown text={text} live={live} typed={typed} />;
  return (
    <>
      <LiveMarkdown text={cut.head} live={false} typed={typed} />
      <button type="button" className="chat-show-rest" onClick={expand}>
        {showRestLabel(cut.hidden)}
      </button>
    </>
  );
}
