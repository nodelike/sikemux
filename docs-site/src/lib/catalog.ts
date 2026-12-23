export type BrandName =
  | "claude"
  | "codex"
  | "opencode"
  | "hermes"
  | "pi"
  | "omp"
  | "grok"
  | "antigravity"
  | "muse"
  | "apple"
  | "linux"
  | "windows"
  | "android"
  | "github"
  | "gitlab"
  | "bitbucket"
  | "forgejo"
  | "aws"
  | "cloudflare"
  | "vercel"
  | "googleplay"
  | "gmail"
  | "googlecalendar"
  | "googledrive"
  | "rundeck"
  | "jira"
  | "linear"
  | "slack"
  | "signoz"
  | "postgresql"
  | "mysql"
  | "sqlite"
  | "asana"
  | "atlassian"
  | "canva"
  | "context7"
  | "datadog"
  | "figma"
  | "hubspot"
  | "huggingface"
  | "intercom"
  | "neon"
  | "netlify"
  | "notion"
  | "paypal"
  | "posthog"
  | "prisma"
  | "railway"
  | "sentry"
  | "stripe"
  | "supabase"
  | "todoist"
  | "webflow"
  | "workos"
  | "openrouter"
  | "ollama"
  | "deepseek"
  | "onepassword"
  | "discord";

export type PageIconName =
  | "book"
  | "download"
  | "rocket"
  | "folder"
  | "run"
  | "contrast"
  | "keyboard"
  | "text"
  | "puzzle"
  | "phone"
  | "stash"
  | "laptop"
  | "refresh"
  | "log-lines"
  | "agents"
  | "message"
  | "shield"
  | "gauge"
  | "home"
  | "bookmark"
  | "cube"
  | "git"
  | "server"
  | "plug"
  | "link"
  | "database"
  | "stack"
  | "tabs"
  | "pointer"
  | "fingerprint"
  | "globe"
  | "command"
  | "terminal"
  | "wrench"
  | BrandName;

export interface NavItem {
  title: string;
  url: string;
  icon: PageIconName;
  marks?: BrandName[];
}

export interface NavGroup {
  label?: string;
  items: NavItem[];
}

export interface NavSection {
  id: string;
  number: string;
  title: string;
  grid?: boolean;
  groups: NavGroup[];
}

export const INSTALL_COMMAND = "curl -fsSL https://sikemux.com/install | sh";

export const NAV_SECTIONS: NavSection[] = [
  {
    id: "getting-started",
    number: "01",
    title: "Getting started",
    groups: [
      {
        label: "Begin",
        items: [
          { title: "Introduction", url: "/", icon: "book" },
          { title: "Install", url: "/getting-started/install", icon: "download", marks: ["apple", "linux", "windows"] },
          { title: "First launch", url: "/getting-started/first-launch", icon: "rocket" },
          { title: "Open a project", url: "/getting-started/projects", icon: "folder" },
          { title: "Run, test and build", url: "/getting-started/run", icon: "run" },
        ],
      },
      {
        label: "Make it yours",
        items: [
          { title: "Appearance", url: "/getting-started/appearance", icon: "contrast" },
          { title: "Keyboard and screen readers", url: "/getting-started/accessibility", icon: "keyboard" },
          { title: "Languages", url: "/getting-started/languages", icon: "text" },
          { title: "Mods", url: "/getting-started/mods", icon: "puzzle" },
        ],
      },
      {
        label: "Everywhere",
        items: [
          { title: "Your phone", url: "/getting-started/phone", icon: "phone", marks: ["apple", "android"] },
          { title: "Sharing and the Stash", url: "/getting-started/stash", icon: "stash" },
          { title: "Devices", url: "/getting-started/hosts", icon: "laptop" },
        ],
      },
      {
        label: "Upkeep",
        items: [
          { title: "Updates", url: "/getting-started/updates", icon: "refresh" },
          { title: "Triage", url: "/getting-started/triage", icon: "log-lines" },
        ],
      },
    ],
  },
  {
    id: "agents",
    number: "02",
    title: "Agents",
    groups: [
      {
        label: "Run",
        items: [
          {
            title: "Supported agents",
            url: "/agents/supported",
            icon: "agents",
            marks: ["claude", "codex", "antigravity"],
          },
          { title: "Chats and terminals", url: "/agents/chats", icon: "message" },
          { title: "Permission modes", url: "/agents/permissions", icon: "shield" },
          { title: "Accounts and limits", url: "/agents/accounts", icon: "gauge" },
        ],
      },
      {
        label: "Coordinate",
        items: [
          { title: "Project Home", url: "/agents/playbook", icon: "home" },
          { title: "What Sikemux remembers", url: "/agents/memory", icon: "bookmark" },
          { title: "The Agent Kernel", url: "/agents/agent-kernel", icon: "cube" },
          { title: "Parallel worktrees and handoffs", url: "/agents/worktrees-and-handoffs", icon: "git" },
          { title: "Linked hosts", url: "/agents/linked-hosts", icon: "server" },
        ],
      },
      {
        label: "Connect",
        items: [
          { title: "Connectors", url: "/agents/connectors", icon: "plug", marks: ["github", "slack", "aws"] },
          { title: "Other apps", url: "/agents/outside-apps", icon: "link" },
          {
            title: "Databases",
            url: "/agents/databases",
            icon: "database",
            marks: ["postgresql", "mysql", "sqlite"],
          },
          {
            title: "Model providers",
            url: "/agents/providers",
            icon: "stack",
            marks: ["openrouter", "ollama", "deepseek"],
          },
          { title: "Secrets from 1Password", url: "/agents/secrets", icon: "onepassword" },
        ],
      },
    ],
  },
  {
    id: "each-agent",
    number: "03",
    title: "Each agent",
    grid: true,
    groups: [
      {
        items: [
          { title: "Claude Code", url: "/each-agent/claude-code", icon: "claude" },
          { title: "Codex", url: "/each-agent/codex", icon: "codex" },
          { title: "OpenCode", url: "/each-agent/opencode", icon: "opencode" },
          { title: "Hermes", url: "/each-agent/hermes", icon: "hermes" },
          { title: "Pi", url: "/each-agent/pi", icon: "pi" },
          { title: "OMP", url: "/each-agent/omp", icon: "omp" },
          { title: "Grok", url: "/each-agent/grok", icon: "grok" },
          { title: "Antigravity", url: "/each-agent/antigravity", icon: "antigravity" },
          { title: "Muse", url: "/each-agent/muse", icon: "muse" },
        ],
      },
    ],
  },
  {
    id: "browser",
    number: "04",
    title: "Browser",
    groups: [
      {
        items: [
          { title: "Desk tabs", url: "/browser/desk-tabs", icon: "tabs" },
          { title: "How agents use pages", url: "/browser/agents-and-pages", icon: "pointer" },
          { title: "Blind-fill Vault and automation", url: "/browser/vault-and-automation", icon: "fingerprint" },
          { title: "WebKit", url: "/browser/webkit", icon: "globe" },
        ],
      },
    ],
  },
  {
    id: "reference",
    number: "05",
    title: "Reference",
    groups: [
      {
        items: [
          { title: "Keyboard shortcuts", url: "/reference/keyboard-shortcuts", icon: "command" },
          { title: "CLI", url: "/reference/cli", icon: "terminal" },
          { title: "MCP tools", url: "/reference/mcp-tools", icon: "wrench" },
        ],
      },
    ],
  },
];

export interface AgentEntry {
  mark: BrandName;
  name: string;
  maker: string;
  runs: string;
  url: string;
  auto: boolean;
  accounts: boolean;
  limits: boolean;
}

export const AGENTS: AgentEntry[] = [
  {
    mark: "claude",
    name: "Claude Code",
    maker: "Anthropic",
    runs: "claude",
    url: "/each-agent/claude-code",
    auto: true,
    accounts: true,
    limits: true,
  },
  {
    mark: "codex",
    name: "Codex",
    maker: "OpenAI",
    runs: "codex app-server",
    url: "/each-agent/codex",
    auto: true,
    accounts: true,
    limits: true,
  },
  {
    mark: "opencode",
    name: "OpenCode",
    maker: "Open source",
    runs: "opencode serve",
    url: "/each-agent/opencode",
    auto: false,
    accounts: false,
    limits: true,
  },
  {
    mark: "hermes",
    name: "Hermes",
    maker: "Nous Research",
    runs: "hermes acp",
    url: "/each-agent/hermes",
    auto: false,
    accounts: false,
    limits: false,
  },
  {
    mark: "pi",
    name: "Pi",
    maker: "Open source",
    runs: "pi --mode rpc",
    url: "/each-agent/pi",
    auto: false,
    accounts: false,
    limits: false,
  },
  {
    mark: "omp",
    name: "OMP",
    maker: "Open source",
    runs: "omp acp",
    url: "/each-agent/omp",
    auto: false,
    accounts: false,
    limits: false,
  },
  {
    mark: "grok",
    name: "Grok",
    maker: "xAI",
    runs: "grok agent",
    url: "/each-agent/grok",
    auto: false,
    accounts: false,
    limits: true,
  },
  {
    mark: "antigravity",
    name: "Antigravity",
    maker: "Google",
    runs: "agy acp",
    url: "/each-agent/antigravity",
    auto: false,
    accounts: true,
    limits: true,
  },
  {
    mark: "muse",
    name: "Muse",
    maker: "Meta",
    runs: "muse serve",
    url: "/each-agent/muse",
    auto: false,
    accounts: false,
    limits: false,
  },
];

export interface ConnectorGroup {
  category: string;
  items: { mark: BrandName; name: string; href?: string }[];
}

export const CONNECTOR_GROUPS: ConnectorGroup[] = [
  {
    category: "Code",
    items: [
      { mark: "github", name: "GitHub" },
      { mark: "gitlab", name: "GitLab" },
      { mark: "bitbucket", name: "Bitbucket" },
      { mark: "forgejo", name: "Forgejo" },
    ],
  },
  {
    category: "Cloud",
    items: [
      { mark: "aws", name: "AWS" },
      { mark: "cloudflare", name: "Cloudflare" },
      { mark: "vercel", name: "Vercel" },
      { mark: "googleplay", name: "Google Play" },
      { mark: "rundeck", name: "Rundeck" },
    ],
  },
  {
    category: "Issues & Chat",
    items: [
      { mark: "jira", name: "Jira" },
      { mark: "linear", name: "Linear" },
      { mark: "slack", name: "Slack" },
    ],
  },
  {
    category: "Observability",
    items: [{ mark: "signoz", name: "SigNoz" }],
  },
  {
    category: "Data",
    items: [
      { mark: "postgresql", name: "PostgreSQL", href: "/agents/databases" },
      { mark: "mysql", name: "MySQL", href: "/agents/databases" },
      { mark: "sqlite", name: "SQLite", href: "/agents/databases" },
    ],
  },
];

export const CONNECTORS_FLAT = CONNECTOR_GROUPS.flatMap((group) => group.items);

export const REMOTE_MCP_SERVERS: { mark: BrandName; name: string }[] = [
  { mark: "asana", name: "Asana" },
  { mark: "atlassian", name: "Atlassian" },
  { mark: "canva", name: "Canva" },
  { mark: "context7", name: "Context7" },
  { mark: "datadog", name: "Datadog" },
  { mark: "figma", name: "Figma" },
  { mark: "gmail", name: "Gmail" },
  { mark: "googlecalendar", name: "Google Calendar" },
  { mark: "googledrive", name: "Google Drive" },
  { mark: "hubspot", name: "HubSpot" },
  { mark: "huggingface", name: "Hugging Face" },
  { mark: "intercom", name: "Intercom" },
  { mark: "neon", name: "Neon" },
  { mark: "netlify", name: "Netlify" },
  { mark: "notion", name: "Notion" },
  { mark: "paypal", name: "PayPal" },
  { mark: "posthog", name: "PostHog" },
  { mark: "prisma", name: "Prisma" },
  { mark: "railway", name: "Railway" },
  { mark: "sentry", name: "Sentry" },
  { mark: "slack", name: "Slack MCP" },
  { mark: "stripe", name: "Stripe" },
  { mark: "supabase", name: "Supabase" },
  { mark: "todoist", name: "Todoist" },
  { mark: "webflow", name: "Webflow" },
  { mark: "workos", name: "WorkOS" },
];

export interface FaqItem {
  question: string;
  answer: string;
}

export const HOME_FAQS: FaqItem[] = [
  {
    question: "What coding agents work in Sikemux?",
    answer:
      "Sikemux runs Claude Code, Codex, OpenCode, Hermes, Pi, OMP, Grok, Antigravity, and Muse, plus any custom agent that speaks the Agent Client Protocol (ACP) or runs in a terminal tab.",
  },
  {
    question: "How does Sikemux run multiple coding agents in parallel without git conflicts?",
    answer:
      "Each chat or worker can run in its own isolated git worktree with APFS copy-on-write build caches on macOS, 10 dedicated ports per checkout, line-owned commits through git_commit, and an atomic linear landing queue.",
  },
  {
    question: "Can I switch a live chat from Claude Code to Codex or another agent?",
    answer:
      "Yes. sikemux-core owns the folded transcript, so you can switch harnesses from the model picker at any idle point. Sikemux builds a deterministic handoff payload scaled to the target model's context window with no LLM summarization step.",
  },
  {
    question: "Which platforms and phones does Sikemux support?",
    answer:
      "Sikemux ships native desktop apps for macOS (Apple Silicon), Linux (Debian, Ubuntu, Arch, AppImage), and Windows, a headless Linux core for servers, and companion apps for iPhone and Android with Live Activities, widgets, and encrypted remote access.",
  },
];

export const AGENTS_FAQS: FaqItem[] = [
  {
    question: "Does Sikemux replace my Claude Code or Codex subscription?",
    answer:
      "No. Sikemux runs the official CLIs already installed on your machine using your own sign-ins, plan limits, or API keys. You can also connect multiple accounts for Claude Code, Codex, and Antigravity and switch when a quota resets.",
  },
  {
    question: "Can I add a custom ACP coding agent to Sikemux?",
    answer:
      "Yes. Any CLI that speaks the Agent Client Protocol can be added in Settings -> Agents or in ~/.config/sikemux/custom-agents.json with its command, arguments, environment variables, and session modes.",
  },
  {
    question: "How does Sikemux track agent status in a terminal tab?",
    answer:
      "Agents that emit the Program Status Protocol (OSC 7501) report working, waiting, and done states directly to the rail, notch island, and phone app. For other terminal agents, Sikemux reads status from the terminal screen.",
  },
];

export const CONNECTORS_FAQS: FaqItem[] = [
  {
    question: "How does Sikemux protect connector tokens and database credentials?",
    answer:
      "Sign-ins stay in your macOS Keychain (or Linux host store) and sync across your devices through an end-to-end encrypted account vault sealed with a key the accounts server never receives. You can also lock sensitive work accounts to one host.",
  },
  {
    question: "How do Remote MCP servers and OAuth trust levels work?",
    answer:
      "Sikemux includes 26 one-click Remote MCP services (such as Notion, Figma, Stripe, Sentry, and Supabase) plus any custom Streamable HTTP endpoint. Each server has an Agent trust level: Read-Only, Confirm Writes (default), or Trusted.",
  },
  {
    question: "Can agents push to GitHub with their own identity instead of my personal token?",
    answer:
      "Yes. Under Settings -> Connectors -> GitHub, you can create a private GitHub App in one click. Agents receive short-lived tokens for reading and PR work, while git push and pr merge are brokered by Sikemux without exposing your SSH key or keychain.",
  },
];

export const PAGE_FAQS: Record<string, FaqItem[]> = {
  "/": HOME_FAQS,
  "/agents/supported": AGENTS_FAQS,
  "/agents/connectors": CONNECTORS_FAQS,
};

export interface HowToSpec {
  name: string;
  description: string;
  steps: { name: string; text: string; url?: string }[];
}

export const HOWTO_SCHEMAS: Record<string, HowToSpec> = {
  "/getting-started/install": {
    name: "How to install Sikemux on macOS, Linux, Windows, or a server",
    description:
      "Install the Sikemux desktop app or headless server core with one command, Homebrew, apt, pacman, or the Windows installer.",
    steps: [
      {
        name: "Run the one-line installer on macOS or Linux",
        text: "Run `curl -fsSL https://sikemux.com/install | sh` in your terminal to install Sikemux in /Applications on macOS or choose desktop app vs headless core on Linux.",
        url: "https://docs.sikemux.com/getting-started/install#one-line",
      },
      {
        name: "Or install with Homebrew or Windows installer",
        text: "On macOS run `brew install --cask nodelike/tap/sikemux`. On Windows download the x64 or arm64 setup installer from GitHub Releases or run `scoop install sikemux/sikemux`.",
        url: "https://docs.sikemux.com/getting-started/install#homebrew",
      },
      {
        name: "Optional: install the headless core on a Linux server",
        text: "Run `curl -fsSL https://sikemux.com/install | sh -s -- --host` on Ubuntu 22.04+, Debian 12+, or RHEL 9+, then approve the printed code at app.sikemux.com/host or in the phone app.",
        url: "https://docs.sikemux.com/getting-started/install#on-a-server",
      },
    ],
  },
  "/getting-started/first-launch": {
    name: "How to complete Sikemux first-launch setup",
    description: "Connect at least one working coding agent and pick your initial git repositories on first launch.",
    steps: [
      {
        name: "Choose or install a working agent",
        text: "In the Agents step, verify an installed agent shows Ready, or click Install or Sign in on a tile (such as Claude Code, Codex, or OpenCode with free models).",
        url: "https://docs.sikemux.com/getting-started/first-launch#agents",
      },
      {
        name: "Select your projects",
        text: "In the Projects step, tick one or more detected git repositories or click Choose folder to add a project path.",
        url: "https://docs.sikemux.com/getting-started/first-launch#projects",
      },
      {
        name: "Open Sikemux and start chatting",
        text: "Click Open Sikemux to save your project list and open your first chat ready for input.",
        url: "https://docs.sikemux.com/getting-started/first-launch#projects",
      },
    ],
  },
  "/agents/worktrees-and-handoffs": {
    name: "How to run parallel agents in isolated git worktrees and hand off chats",
    description:
      "Isolate concurrent coding agents in APFS copy-on-write worktrees with dedicated ports, land linearly via git_commit, and switch harnesses mid-chat.",
    steps: [
      {
        name: "Start an isolated worktree chat or worker",
        text: "Toggle worktree above the composer before your first message, or spawn a worker with `agent_spawn` and `checkout: \"own\"` to create an isolated branch with warm build caches.",
        url: "https://docs.sikemux.com/agents/worktrees-and-handoffs#isolated-git-worktrees-checkout-own",
      },
      {
        name: "Configure per-checkout ports in sikemux.json",
        text: "Declare `ports`, `env`, and `tasks` in sikemux.json so every worktree receives 10 persistent ports in 21000-30999 and verify with `setup_check`.",
        url: "https://docs.sikemux.com/agents/worktrees-and-handoffs#per-checkout-ports-heavy-command-queuing-and-resource-locks",
      },
      {
        name: "Land commits linearly with git_commit",
        text: "Call `git_commit` with `land: true` and `push: true` so sikemux-core replays only the lines that agent wrote onto the base branch tip after batch verification.",
        url: "https://docs.sikemux.com/agents/worktrees-and-handoffs#line-owned-commits-and-the-linear-landing-queue-git_commit",
      },
      {
        name: "Hand off a live chat across harnesses",
        text: "At any idle point, pick another harness (such as Codex or Antigravity) from the model picker; sikemux-core builds a deterministic handoff payload scaled to the target context window.",
        url: "https://docs.sikemux.com/agents/worktrees-and-handoffs#live-cross-harness-handoffs",
      },
    ],
  },
  "/getting-started/phone": {
    name: "How to pair your iPhone or Android phone with Sikemux",
    description:
      "Sign in to your Sikemux account on Mac and phone to monitor agents, answer permission asks, and view plan limits from anywhere.",
    steps: [
      {
        name: "Sign in on your Mac or host",
        text: "Open Settings -> Account in Sikemux and sign in with Apple, Google, GitHub, Microsoft, or email to enable remote access.",
        url: "https://docs.sikemux.com/getting-started/phone#getting-started",
      },
      {
        name: "Pair your phone via QR code",
        text: "Open Devices (Cmd+Shift+H), click Pair device, scan the QR code with your phone camera, and sign in to the same Sikemux account on iPhone or Android.",
        url: "https://docs.sikemux.com/getting-started/phone#getting-started",
      },
      {
        name: "Set access permissions and optional biometric lock",
        text: "Choose Full access or Watch mode per phone on the Devices page, and enable Lock Sikemux in the phone account sheet to require Face ID, Touch ID, or passcode.",
        url: "https://docs.sikemux.com/getting-started/phone#the-lock",
      },
    ],
  },
};

export function normalizeUrl(url: string): string {
  const clean = url.replace(/(index)?\.html$/, "").replace(/\/+$/, "");
  return clean || "/";
}

export const FLAT_NAV_ITEMS: (NavItem & { sectionNumber: string; sectionTitle: string; sectionUrl: string; group?: string })[] =
  NAV_SECTIONS.flatMap((section) => {
    const firstUrl = section.groups[0]?.items[0]?.url ?? "/";
    return section.groups.flatMap((group) =>
      group.items.map((item) => ({
        ...item,
        sectionNumber: section.number,
        sectionTitle: section.title,
        sectionUrl: firstUrl,
        group: group.label,
      })),
    );
  });

export function navInfoForUrl(url: string) {
  const norm = normalizeUrl(url);
  return FLAT_NAV_ITEMS.find((item) => normalizeUrl(item.url) === norm);
}

export function sectionIdForUrl(url: string): string {
  const number = navInfoForUrl(url)?.sectionNumber;
  return (NAV_SECTIONS.find((section) => section.number === number) ?? NAV_SECTIONS[0]).id;
}

export function neighborsForUrl(url: string): { prev?: NavItem; next?: NavItem } {
  const norm = normalizeUrl(url);
  const idx = FLAT_NAV_ITEMS.findIndex((item) => normalizeUrl(item.url) === norm);
  if (idx === -1) return {};
  return {
    prev: idx > 0 ? FLAT_NAV_ITEMS[idx - 1] : undefined,
    next: idx < FLAT_NAV_ITEMS.length - 1 ? FLAT_NAV_ITEMS[idx + 1] : undefined,
  };
}

export function sectionPageCount(section: NavSection): number {
  return section.groups.reduce((sum, group) => sum + group.items.length, 0);
}
