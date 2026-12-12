import { type ComponentType, memo, useContext, useRef, useState } from "react";
import { CopyButton } from "../ui/CopyButton";
import {
  IconActivity,
  IconAgents,
  IconAws,
  IconBell,
  IconBoard,
  IconBriefcase,
  IconBolt,
  IconCheck,
  IconCommit,
  IconCube,
  IconFilePlus,
  IconFlask,
  IconGit,
  IconImage,
  IconPush,
  IconRundeck,
  IconServer,
  IconShare,
  IconTimer,
  IconUser,
  IconAgent,
  IconBook,
  IconCamera,
  IconChevron,
  IconClick,
  IconClock,
  IconClose,
  IconCode,
  IconCommand,
  IconDashboard,
  IconDownload,
  IconEye,
  IconFile,
  IconFolder,
  IconGlobe,
  IconHighlighter,
  IconHomeButton,
  IconHourglass,
  IconIssue,
  IconKeyboard,
  IconLink,
  IconLogLines,
  IconMessage,
  IconMouse,
  IconMove,
  IconNetwork,
  IconPanel,
  IconPencil,
  IconPhone,
  IconPinch,
  IconPlug,
  IconPointer,
  IconPresentation,
  IconPullRequest,
  IconPuzzle,
  IconRecord,
  IconRefresh,
  IconResize,
  IconRocket,
  IconRotate,
  IconRun,
  IconSearch,
  IconSquarePlus,
  IconStatus,
  IconSteps,
  IconStop,
  IconSwipe,
  IconTabs,
  IconTap,
  IconTerminal,
  IconText,
  IconTouchPath,
  IconTrash,
  IconUnlink,
  IconUpload,
  IconWarning,
  IconWaterfall,
  IconWindow,
  IconWorkflow,
  IconWrench,
  Logo,
} from "@shared/ui/Icons";
import bitbucketMark from "../../../../../app/assets/icons/bitbucket.svg";
import cloudflareMark from "../../../../../app/assets/icons/cloudflare.svg";
import forgejoMark from "../../../../../app/assets/icons/forgejo.svg";
import giteaMark from "../../../../../app/assets/icons/gitea.svg";
import githubMark from "../../../../../app/assets/icons/github.svg";
import gitlabMark from "../../../../../app/assets/icons/gitlab.svg";
import jiraMark from "../../../../../app/assets/icons/jira.svg";
import linearMark from "../../../../../app/assets/icons/linear.svg";
import slackMark from "../../../../../app/assets/icons/slack.svg";
import vercelMark from "../../../../../app/assets/icons/vercel.svg";
import { ChatFileRef, useFileRef } from "../files/FileRef";
import { openLink, ToolDetailContext } from "../transcript/chatAgent";
import { ChatImage } from "../files/ChatImage";
import { DiffBody } from "./DiffView";
import { LiveSeconds } from "../transcript/LiveSeconds";
import { Shimmer } from "../ui/Shimmer";
import { useCutOff } from "../transcript/useCutOff";
import { toolKind, toolRunning, toolUrl } from "../../shared/chat/toolLabels";
import { useToolDetail } from "../../shared/chat/useToolDetail";
import {
  OUTPUT_FOLD_LINES,
  toolElapsed,
  toolIconName,
  type ToolIconName,
} from "../../shared/chat/toolView";
import { attachmentName } from "../../shared/chat/transcript";
import type { ChatPart, ToolCall, ToolOutput } from "@shared/wire.generated";

/** A service's own mark, in its own colours, from the Mac's icons. */
function brandMark(src: string): ComponentType<{ size?: number }> {
  return function BrandMark({ size = 14 }: { size?: number }) {
    return <img src={src} width={size} height={size} alt="" />;
  };
}

const TOOL_ICONS: Record<ToolIconName, ComponentType<{ size?: number }>> = {
  agents: IconAgents,
  aws: IconAws,
  bell: IconBell,
  board: IconBoard,
  briefcase: IconBriefcase,
  bolt: IconBolt,
  check: IconCheck,
  commit: IconCommit,
  cube: IconCube,
  "file-plus": IconFilePlus,
  flask: IconFlask,
  git: IconGit,
  image: IconImage,
  push: IconPush,
  rundeck: IconRundeck,
  server: IconServer,
  share: IconShare,
  timer: IconTimer,
  user: IconUser,
  bitbucket: brandMark(bitbucketMark),
  cloudflare: brandMark(cloudflareMark),
  forgejo: brandMark(forgejoMark),
  gitea: brandMark(giteaMark),
  github: brandMark(githubMark),
  gitlab: brandMark(gitlabMark),
  jira: brandMark(jiraMark),
  linear: brandMark(linearMark),
  slack: brandMark(slackMark),
  vercel: brandMark(vercelMark),
  activity: IconActivity,
  agent: IconAgent,
  book: IconBook,
  camera: IconCamera,
  click: IconClick,
  clock: IconClock,
  close: IconClose,
  code: IconCode,
  command: IconCommand,
  dashboard: IconDashboard,
  download: IconDownload,
  eye: IconEye,
  file: IconFile,
  folder: IconFolder,
  globe: IconGlobe,
  highlighter: IconHighlighter,
  "home-button": IconHomeButton,
  hourglass: IconHourglass,
  issue: IconIssue,
  keyboard: IconKeyboard,
  link: IconLink,
  "log-lines": IconLogLines,
  logo: Logo,
  message: IconMessage,
  mouse: IconMouse,
  move: IconMove,
  network: IconNetwork,
  panel: IconPanel,
  pencil: IconPencil,
  phone: IconPhone,
  pinch: IconPinch,
  plug: IconPlug,
  pointer: IconPointer,
  presentation: IconPresentation,
  "pull-request": IconPullRequest,
  puzzle: IconPuzzle,
  record: IconRecord,
  refresh: IconRefresh,
  resize: IconResize,
  rocket: IconRocket,
  rotate: IconRotate,
  run: IconRun,
  search: IconSearch,
  "square-plus": IconSquarePlus,
  status: IconStatus,
  steps: IconSteps,
  stop: IconStop,
  swipe: IconSwipe,
  tabs: IconTabs,
  tap: IconTap,
  terminal: IconTerminal,
  text: IconText,
  "touch-path": IconTouchPath,
  trash: IconTrash,
  unlink: IconUnlink,
  upload: IconUpload,
  warning: IconWarning,
  waterfall: IconWaterfall,
  window: IconWindow,
  workflow: IconWorkflow,
  wrench: IconWrench,
};

function ToolKindIcon({ tool }: { tool: ToolCall }) {
  const Icon = TOOL_ICONS[toolIconName(tool)];
  return <Icon size={11} />;
}

function ToolTarget({ text }: { text: string }) {
  const link = toolUrl(text);
  if (!link) return <>{text}</>;
  return (
    <>
      {link.before}
      <a
        className="chat-tool-link"
        href={link.url}
        onClick={(event) => {
          event.preventDefault();
          openLink(link.url);
        }}
      >
        {link.raw}
      </a>
      {link.after}
    </>
  );
}

/* A command and what it printed, the way a terminal would have shown them. */
function ToolTerminal({
  command,
  output,
  exitCode,
  failed,
}: {
  command: string | null;
  output?: ToolOutput;
  exitCode?: number;
  failed: boolean;
}) {
  const [whole, setWhole] = useState(false);
  const lines = output?.text ? output.text.split("\n") : [];
  const folds = lines.length > OUTPUT_FOLD_LINES;
  const folded = folds && !whole;
  return (
    <div className="chat-tool-terminal">
      {command !== null && (
        <div className="chat-tool-command">
          <span className="chat-tool-prompt" aria-hidden="true">
            $
          </span>
          <pre>{command}</pre>
          <CopyButton value={command} label="command" size={12} />
        </div>
      )}
      {output?.image && (
        <div className="chat-tool-picture">
          <ChatImage
            src={`data:${output.image.mimeType};base64,${output.image.data}`}
            name={attachmentName(output.image.mimeType)}
          />
        </div>
      )}
      {output &&
        (output.text ? (
          <div className={`chat-tool-output${folded ? " folded" : ""}`}>
            <pre>
              {folded
                ? lines.slice(0, OUTPUT_FOLD_LINES).join("\n")
                : output.text}
            </pre>
            <CopyButton value={output.text} label="output" size={12} />
          </div>
        ) : (
          !output.image && (
            <div className="chat-tool-output empty">No output</div>
          )
        ))}
      {folds && (
        <button
          type="button"
          className="chat-tool-more"
          onClick={() => setWhole(!whole)}
        >
          {folded ? `Show all ${lines.length} lines` : "Show fewer lines"}
        </button>
      )}
      {output?.cut && (!folds || whole) && (
        <div className="chat-tool-note">
          The rest of the output was not kept
        </div>
      )}
      {failed && exitCode !== undefined && (
        <div className="chat-tool-exit">exit {exitCode}</div>
      )}
    </div>
  );
}

export const ToolRow = memo(function ToolRow({
  part,
}: {
  part: Extract<ChatPart, { kind: "tool" }>;
}) {
  const [open, setOpen] = useState(false);
  const read = useContext(ToolDetailContext);
  const { detail: shown } = useToolDetail(
    read,
    part,
    open && (part.diff !== undefined || part.output !== undefined),
  );
  const targetRef = useRef<HTMLSpanElement>(null);
  const tool = part.tool;
  const rowKind = tool.row.action;
  const { diff, output, failure } = part;
  const status = tool.status ?? "pending";
  const running = toolRunning(tool);
  const file = useFileRef(tool.row.path);
  const target = tool.row.target;
  const detail = tool.row.detail;
  const linked = !file && toolUrl(target) !== null;
  const command = tool.kind === "execute" ? tool.title.trim() : null;
  /* The row holds one line of a command, so the whole of it is worth
       opening while it runs, or when the line ends in an ellipsis or leaves lines out. */
  const overflowing = useCutOff(targetRef, command !== null && !running);
  const cutOff =
    command !== null && (running || overflowing || command !== target);
  const opens = Boolean(diff || output || failure) || cutOff;
  const elapsed = toolElapsed(part);
  const toggle = () => setOpen((current) => !current);
  const targetText =
    target || detail ? (
      <>
        {file ? (
          <ChatFileRef
            refers={file.ref}
            state={file.state}
            label={target}
            size={17}
          />
        ) : (
          <ToolTarget text={target} />
        )}
        {detail && <span className="chat-tool-arg">{detail}</span>}
      </>
    ) : null;
  const lead = (
    <>
      <span className="chat-tool-tick" aria-hidden="true" />
      <span className="chat-tool-icon">
        <ToolKindIcon tool={tool} />
      </span>
      <span className="chat-tool-kind">{toolKind(tool)}</span>
      <span
        className={`chat-tool-target${running && targetText ? " chat-shimmer" : ""}`}
        ref={targetRef}
      >
        {running && targetText ? <Shimmer>{targetText}</Shimmer> : targetText}
      </span>
    </>
  );
  // Only a change or a failure asks to be opened; a command's output waits to be pointed at.
  const quiet = !diff && status !== "failed";
  const end = (
    <>
      {diff && (
        <span className="chat-tool-stat">
          <span className="chat-diff-adds">+{diff.adds}</span>
          <span className="chat-diff-dels">−{diff.dels}</span>
        </span>
      )}
      {running ? <LiveSeconds since={part.startedAt} /> : elapsed}
      {opens && (
        <IconChevron
          size={10}
          className={`chat-tool-chevron${quiet ? " quiet" : ""}`}
        />
      )}
    </>
  );
  const rowProps = {
    className: `chat-tool status-${status}${running ? " live" : ""}`,
    "data-kind": rowKind,
  };
  return (
    <div className="chat-tool-node">
      {/* A row whose target opens a file or a page cannot itself be a
                button, so what is left of it opens the detail instead. */}
      {opens && !file && !linked ? (
        <button
          type="button"
          {...rowProps}
          aria-expanded={open}
          onClick={toggle}
        >
          <span className="chat-tool-line">
            {lead}
            <span className="chat-tool-end">{end}</span>
          </span>
        </button>
      ) : (
        <div {...rowProps}>
          <span className="chat-tool-line">
            {lead}
            {opens ? (
              <button
                type="button"
                className="chat-tool-end"
                aria-expanded={open}
                aria-label={
                  open ? "Hide what the call did" : "Show what the call did"
                }
                onClick={toggle}
              >
                {end}
              </button>
            ) : (
              <span className="chat-tool-end">{end}</span>
            )}
          </span>
        </div>
      )}
      {opens && open && (
        <div className="chat-tool-detail">
          {diff ? (
            shown?.diff && <DiffBody diff={shown.diff} />
          ) : command !== null || output ? (
            <ToolTerminal
              command={command}
              output={shown?.output}
              exitCode={output?.exitCode}
              failed={status === "failed"}
            />
          ) : (
            <div className="chat-tool-out">{failure}</div>
          )}
        </div>
      )}
    </div>
  );
});
