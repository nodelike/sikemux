/*
 * Stands in for `@sikemux/native`, the Rust client, when the app runs in the
 * showcase: one Mac is already paired and answers from the demo world instead
 * of the network.
 */
import type { MdElement } from '@shared/markdown/types';
import AGENT_CATALOG from '../../shared/agents/catalog.generated.json' with { type: 'json' };
import type { ChatMessage, CoreCalls } from '@shared/wire.generated';
import {
  agentUsages,
  CHATS,
  CORE,
  HOST,
  LAUNCHERS,
  PANE_PICTURE,
  PROJECTS,
  PROJECT_FILES,
  QUESTIONS,
  CALLS,
  TURNS,
  LINES,
  RECENT,
  RECORDED,
  SESSIONS,
  TRACKED,
  chatHead,
  recordedView,
  chatRows,
  permissionPayload,
} from './world.ts';

function tagged<Inner>(tag: string) {
  class Variant {
    readonly tag = tag;
    readonly inner: Inner;
    constructor(inner: Inner) {
      this.inner = inner;
    }
    static new(inner: Inner) {
      return new Variant(inner);
    }
    static instanceOf(value: unknown): value is Variant {
      return (value as Variant | undefined)?.tag === tag;
    }
  }
  return Variant;
}

export const CoreEvent = {
  Chat: tagged<{ agentId: string; seq: bigint; changesJson: string }>('Chat'),
  View: tagged<{ viewJson: string }>('View'),
};

export const ChatAttachment = {
  Live: tagged<{ viewJson: string; mark: { feed: string; seq: bigint } }>('Live'),
  Resumed: tagged<{ changesJson: string; mark: { feed: string; seq: bigint } }>('Resumed'),
  Missing: tagged<Record<string, never>>('Missing'),
};

export const MobileError = Object.fromEntries(
  (['Refused', 'Connection', 'Invalid', 'Outdated', 'Unpaired'] as const).map((tag) => [
    tag,
    {
      new: (inner: { message: string; macIsOlder?: boolean } = { message: tag }) =>
        Object.assign(new Error(`MobileError.${tag}`), { tag, inner }),
      instanceOf: (error: unknown) =>
        (error as { tag?: string } | undefined)?.tag === tag && 'inner' in (error as object),
    },
  ]),
);

const files = ((globalThis as { sikemuxTestFiles?: Map<string, string> }).sikemuxTestFiles ??= new Map());
files.set(
  'file:///document/paired-devices.json',
  JSON.stringify([
    {
      core: CORE,
      access: 'full',
      pairedAt: Date.now() - 86_400_000 * 6,
      name: HOST.name,
      model: HOST.model,
      channel: 'stable',
      backdrop: { texture: true, image: { id: 'pane', uri: PANE_PICTURE } },
      lastSeen: Date.now(),
    },
  ]),
);

type Listener = {
  events(events: unknown[]): void;
  closed(): void;
};

const projectPath = (id: string) => PROJECTS.find((project) => project.id === id)?.path ?? '/';

const GROUP_LABELS = { blocked: 'Needs input', working: 'Working', done: 'Done', idle: 'Idle' } as const;

/** How the core shows each demo chat, in the order it lists them. */
function shown() {
  return CHATS.filter((chat) => !chat.unlisted)
    .map((chat) => {
      const asks = chat.asking || QUESTIONS.some((question) => question.agentId === chat.agentId && question.blocked);
      const group = asks ? 'blocked' : chat.running ? 'working' : 'idle';
      return {
        agentId: chat.agentId,
        name: chat.name,
        cli: chat.provider,
        title: chat.title,
        titled: true,
        project: chat.project,
        projectName: PROJECTS.find((project) => project.id === chat.project)?.name,
        status: group,
        group,
        label: GROUP_LABELS[group],
        unread: false,
        subagents: 0,
        tasks: 0,
        busy: group !== 'idle',
        failed: false,
        background: false,
        activeAt: Date.now(),
        turn: TURNS[chat.agentId],
        line: LINES[chat.agentId],
        chief: PROJECTS.some((project) => 'chief' in project && project.chief === chat.agentId) || undefined,
      };
    })
    .sort((a, b) => Object.keys(GROUP_LABELS).indexOf(a.group) - Object.keys(GROUP_LABELS).indexOf(b.group));
}

/** The host's inbox as its core would rank the demo world. */
function inbox() {
  const by = (chat: (typeof CHATS)[number]) => ({
    agentId: chat.agentId,
    name: chat.name,
    cli: chat.provider,
    project: chat.project,
    title: chat.title,
    feed: chat.agentId,
    heading: chat.title,
    recordings: [],
  });
  const chat = (agentId: string) => CHATS.find((known) => known.agentId === agentId) ?? CHATS[0];
  const needs = [
    ...CHATS.filter((known) => known.asking).map((known) => ({
      ...by(known),
      id: `permission:${known.agentId}`,
      tier: 'needs',
      kind: 'permission',
      what: 'Needs your permission',
      detail: known.asking?.command,
      at: Date.now() - 90_000,
      requestId: `ask-${known.agentId}`,
    })),
    ...QUESTIONS.map((question) => ({
      ...by(chat(question.agentId)),
      id: `question:${question.id}`,
      tier: 'needs',
      kind: question.blocked ? 'question' : 'assumption',
      what: question.blocked ? 'Asks you' : `Went on assuming ${question.assumption}`,
      detail: question.text,
      at: question.at,
      questionId: question.id,
    })),
  ];
  const listed = new Set(needs.map((item) => item.agentId));
  const working = CHATS.filter((known) => known.running && !listed.has(known.agentId));
  const finished = CHATS.filter((known) => known.handoff).map((known) => ({
    ...by(known),
    id: `agent:${known.agentId}`,
    tier: 'review',
    kind: 'changes',
    what: 'Finished, changed 3 files',
    at: Date.now() - 1_800_000,
    handoff: { answer: known.handoff?.answer, files: known.handoff?.files, edited: known.handoff?.files.length },
    recordings: known.handoff?.recording
      ? [{ path: '/Users/edon/Movies/Sikemux/refunds.mov', seconds: known.handoff.recording, at: Date.now() - 1_900_000 }]
      : [],
  }));
  return {
    items: [
      ...needs,
      ...finished,
      ...working.map((known) => ({
        ...by(known),
        id: `agent:${known.agentId}`,
        tier: 'progress',
        kind: 'working',
        what: 'Working',
        at: Date.now() - 300_000,
      })),
    ],
    working: working.length,
    away: false,
    agentMessages: {},
    remoteAgents: [],
    agents: shown(),
    projects: {},
    needs: {},
  };
}

/** How a project stands and how many calls of its wait, as the core works them out. */
function standingOf(project: { id: string; path: string }) {
  const calls = CALLS.filter((call) => call.state === 'open' && call.project === project.path).length;
  const states = CHATS.filter((chat) => chat.project === project.id).map((chat) => TURNS[chat.agentId]?.state);
  const standing =
    calls || states.includes('needsYou')
      ? 'needsYou'
      : states.some((state) => state === 'working' || state === 'waiting')
        ? 'atWork'
        : undefined;
  return { standing, calls: calls || undefined };
}

function view() {
  return {
    calls: CALLS,
    workspace: {
      projects: PROJECTS.map((project) => ({
        ...project,
        codeHost: project.codeHost && { ...project.codeHost, plugin: 'sikemux.github', label: 'GitHub' },
        agents: CHATS.filter((chat) => !chat.unlisted && chat.project === project.id).length || undefined,
        ...standingOf(project),
      })),
      agents: CHATS.map((chat) => ({
        id: chat.agentId,
        provider: chat.provider,
        name: chat.name,
        project: chat.project,
        cwd: projectPath(chat.project),
        title: chat.title,
        permissionMode: chat.permissionMode,
      })),
      launchers: LAUNCHERS.map((launcher) => ({ ...launcher, configOptions: null })),
      palette: {},
      backdrop: { texture: true, image: 'pane' },
    },
    sessions: SESSIONS.map((session) => ({
      id: session.id,
      kind: session.task ? 'task' : 'terminal',
      running: true,
      cols: 120,
      rows: 34,
      attached: 0,
      project: session.project,
      task: session.task && {
        ...session.task,
        executionId: `run-${session.id}`,
        terminalKey: `task-${session.id}`,
        taskId: session.task.label,
        source: 'project',
      },
      killed: false,
      unread: false,
    })),
    chats: CHATS.map((chat) => ({
      agentId: chat.agentId,
      name: chat.name,
      provider: chat.provider,
      title: chat.title,
      cwd: projectPath(chat.project),
      state: 'ready',
      running: chat.running,
      pendingPermissions: chat.asking ? [`ask-${chat.agentId}`] : [],
      launcher: chat.provider,
      permissionMode: chat.permissionMode,
      asleep: chat.asleep ?? false,
      unread: false,
      group: QUESTIONS.some((question) => question.agentId === chat.agentId && question.blocked) ? 'blocked' : undefined,
    })),
    attentions: CHATS.flatMap((chat) => {
      const request = permissionPayload(chat);
      return request
        ? [
            {
              id: `ask-${chat.agentId}`,
              kind: 'permission',
              agentId: chat.agentId,
              provider: chat.provider,
              cwd: projectPath(chat.project),
              request,
              at: Date.now() - 90_000,
              choices: { allowOnce: 'allow', reject: 'reject' },
            },
          ]
        : [];
    }),
    recent: RECENT.map((chat) => ({
      id: chat.id,
      provider: chat.provider,
      title: chat.title,
      project: chat.project,
      cwd: projectPath(chat.project),
      activeAt: Date.now() - chat.hours * 3_600_000,
    })),
    inbox: inbox(),
    layout: {},
    account: null,
    faceStyle: { on: false, pack: 'all', shape: 'mixed', motion: true },
  };
}

/** Gives each text its whole markdown tree, as a host sends it, read by the core's own parser. */
async function withTrees(rows: ChatMessage[]): Promise<ChatMessage[]> {
  const jobs: Array<{ text: string; assign: (blocks: MdElement[]) => void }> = [];
  for (const row of rows) {
    for (const part of row.parts) {
      if (part.kind === 'text' || part.kind === 'thought') {
        jobs.push({ text: part.text, assign: (blocks) => (part.md = { blocks, n: part.text.length }) });
      }
    }
    for (const letter of row.letters ?? []) {
      if (!letter.tree && letter.text) {
        jobs.push({ text: letter.text, assign: (blocks) => (letter.tree = { blocks, n: letter.text.length }) });
      }
      const req = letter.trigger?.request;
      if (req && !req.bodyTree && req.body) {
        let fenced = `\`\`\`text\n${req.body}\n\`\`\``;
        try {
          fenced = `\`\`\`json\n${JSON.stringify(JSON.parse(req.body), null, 2)}\n\`\`\``;
        } catch {
          // Non-JSON payload keeps text fence.
        }
        jobs.push({ text: fenced, assign: (blocks) => (req.bodyTree = { blocks, n: fenced.length }) });
      }
    }
  }
  if (jobs.length === 0) return rows;
  const response = await fetch('/showcase/markdown', { method: 'POST', body: JSON.stringify(jobs.map((job) => job.text)) });
  const trees = (await response.json()) as MdElement[][];
  jobs.forEach((job, index) => job.assign(trees[index]));
  return rows;
}

/** What the pretend host answers, by the core's own call names, so a renamed call fails the typecheck. */
const HOST_CALLS: { [M in keyof CoreCalls]?: (params: CoreCalls[M]['params']) => unknown } = {
  questions: () => QUESTIONS.map((question) => ({ ...question, multi: false })),
  agentCatalog: () => AGENT_CATALOG,
  agentUsages: () => agentUsages(),
  readAgentUsages: () => agentUsages(),
  chatToolDetail: ({ agentId, toolCallId }) => RECORDED.find((chat) => chat.agentId === agentId)?.recorded?.details[toolCallId] ?? {},
  closedAgents: () => [],
  agentSessions: () => [],
  projectEntries: ({ query }) =>
    PROJECT_FILES.filter((path) => path.toLowerCase().includes((query ?? '').toLowerCase())).map((path) => ({ path, folder: false })),
  codeHostTracked: () => ({ value: TRACKED }),
  codeHostTrackedContext: ({ number }) => {
    const item = TRACKED.find((known) => known.number === number);
    return { value: { uri: item?.url ?? '', title: `#${number} ${item?.title ?? ''}`, text: item?.title ?? '' } };
  },
  promptChat: () => ({}),
  editMessage: () => null,
  callSeen: () => null,
  answerCall: () => null,
  callNotMine: () => null,
  takeStep: () => null,
  browserTabs: () => ({
    tabs: [
      { id: 'tab-invoice', title: 'Invoice INV-2041', url: 'https://pay.acme.test/invoices/INV-2041' },
      { id: 'tab-cart', title: 'Your cart', url: 'https://shop.acme.test/cart' },
      { id: 'tab-orders', title: 'Orders', url: 'http://localhost:5173/orders' },
    ],
    activeTabId: 'tab-invoice',
  }),
  openChief: ({ project }) => ({ agentId: PROJECTS.find((known) => known.id === project && 'chief' in known)?.chief ?? CHATS[0].agentId }),
};

class Connection {
  private open = true;

  constructor(listener: Listener) {
    setTimeout(() => listener.events([CoreEvent.View.new({ viewJson: JSON.stringify(view()) })]), 0);
  }

  isOpen() {
    return this.open;
  }

  close() {
    this.open = false;
  }

  async host() {
    return JSON.stringify({ ...HOST, version: '0.4.2', channel: 'stable' });
  }

  async wakeChat() {}

  async attachChat(agentId: string) {
    const chat = [...CHATS, ...RECORDED].find((known) => known.agentId === agentId);
    if (!chat) return ChatAttachment.Missing.new({});
    if (chat.recorded) {
      return ChatAttachment.Live.new({ viewJson: JSON.stringify(recordedView(chat.recorded)), mark: { feed: chat.agentId, seq: 0n } });
    }
    const rows = await withTrees(chatRows(chat));
    return ChatAttachment.Live.new({
      viewJson: JSON.stringify({ head: chatHead(chat), rows }),
      mark: { feed: chat.agentId, seq: 0n },
    });
  }

  async detachChat() {}
  async prompt() {}
  async attachFile(_agentId: string, name: string) {
    return `/Users/demo/Library/Caches/com.nodelike.sikemux/pasted/${name}`;
  }
  async cancel() {}
  async answerPermission() {}
  async setChatConfig(_agentId: string, _configId: string, value: string) {
    return value;
  }
  async startChat() {
    return CHATS[0].agentId;
  }
  async resumeChat() {
    return CHATS[0].agentId;
  }
  async unpair() {}
  async setForeground() {}
  async saveBackdrop() {
    return undefined;
  }
  async call(method: string, params: string): Promise<string> {
    const answer = HOST_CALLS[method as keyof typeof HOST_CALLS] as ((params: never) => unknown) | undefined;
    if (!answer) throw new Error(`the showcase host does not know ${method}`);
    return JSON.stringify(answer(JSON.parse(params) as never));
  }
  async callToFile(method: string): Promise<string> {
    throw new Error(`the showcase host does not know ${method}`);
  }
}

const PHONE_ID = 'a3f9c27e51d04b8e9c6f2a7d18e3b5c40f9e7a2d6b1c8e5f3a0d9c7b6e4f2a1d';

export class DeviceIdentity {
  id() {
    return PHONE_ID;
  }

  signLive() {
    return '';
  }

  signRegistration() {
    return '';
  }

  signPush() {
    return '';
  }
}

export class Device {
  static async create() {
    return new Device();
  }

  id() {
    return PHONE_ID;
  }

  async connect(_core: string, listener: Listener) {
    return new Connection(listener);
  }

  async close() {}
}

export const newDeviceKey = (): ArrayBuffer => new Uint8Array(32).buffer;
