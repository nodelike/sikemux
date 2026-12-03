import { spawn, execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { chmodSync, copyFileSync, createWriteStream, existsSync, mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { homedir, platform } from 'node:os';
import { join } from 'node:path';
import { REPO, readRepo } from './surface.mjs';
import { AGY, CLAUDE, sandboxed } from './sandbox.mjs';

const EVAL = join(REPO, 'evals/tools');
const SERVER_PREFIX = /^mcp__([^_]+(?:[-_][^_]+)*?)__(.+)$/;
const AGY_BUILT_IN = {
  run_command: 'Bash',
  read_file: 'Read',
  edit_file: 'Edit',
  write_file: 'Write',
  send_message: 'SendMessage',
  search_web: 'WebSearch',
};

export const MODELS = {
  sonnet: { runner: 'claude', id: 'claude-sonnet-5-5' },
  opus: { runner: 'claude', id: 'claude-opus-5-5' },
  haiku: { runner: 'claude', id: 'claude-haiku-5-5' },
  deepseek: { runner: 'omp', id: 'deepseek-ai/DeepSeek-V4.1-Flash-ultra-chat' },
  neon: { runner: 'antigravity', id: 'gemini-4-neon-high', gateway: true },
};

export function mcpServers({ tools, dir, rivals = [] }) {
  const servers = tools ? { 'sikemux-tools': tools } : {};
  for (const rival of rivals) {
    servers[rival] = { command: process.execPath, args: [join(EVAL, 'lib/rival.mjs'), join(EVAL, `rivals/${rival.toLowerCase()}.json`), dir] };
  }
  return { mcpServers: servers };
}

const groups = new Set();

export function killAll() {
  for (const group of groups) stopGroup(group, 'SIGKILL');
}

function stopGroup(group, signal) {
  try {
    process.kill(-group, signal);
  } catch {
    groups.delete(group);
  }
}

// The Claude sign-in is read fresh for each run and handed over in the environment, so no sandbox ever touches the keychain.
// On Linux Claude keeps it in a file instead. TOOL_EVAL_CLAUDE_CONFIG names another account's config folder to sign in as.
export function claudeToken() {
  const folder = process.env.TOOL_EVAL_CLAUDE_CONFIG;
  const service = folder ? `Claude Code-credentials-${createHash('sha256').update(folder).digest('hex').slice(0, 8)}` : 'Claude Code-credentials';
  const stored =
    platform() === 'darwin'
      ? execFileSync('/usr/bin/security', ['find-generic-password', '-s', service, '-a', process.env.USER, '-w'], { encoding: 'utf8' })
      : readFileSync(join(folder ?? join(homedir(), '.claude'), '.credentials.json'), 'utf8');
  return JSON.parse(stored).claudeAiOauth.accessToken;
}

export function run({ command, args, cwd, env, dir, timeoutMs, profile = join(dir, 'sandbox.sb') }) {
  return new Promise((resolve) => {
    const out = createWriteStream(join(dir, 'transcript.jsonl'));
    const err = createWriteStream(join(dir, 'stderr.log'));
    const [program, argv] = sandboxed(profile, command, args);
    const child = spawn(program, argv, { cwd, env, stdio: ['ignore', 'pipe', 'pipe'], detached: true });
    groups.add(child.pid);
    child.stdout.pipe(out);
    child.stderr.pipe(err);
    let timedOut = false;
    const timer = setTimeout(() => {
      timedOut = true;
      stopGroup(child.pid, 'SIGTERM');
      setTimeout(() => stopGroup(child.pid, 'SIGKILL'), 5000);
    }, timeoutMs);
    child.on('close', (code) => {
      clearTimeout(timer);
      stopGroup(child.pid, 'SIGKILL');
      groups.delete(child.pid);
      out.end(() => resolve({ code, timedOut }));
    });
  });
}

// The lines Sikemux's native Claude driver appends to Claude's system prompt when it offers sikemux-tools.
export function sikemuxSystemLines(at) {
  const constant = (path, name) => readRepo(path, at).match(new RegExp(`const ${name}: &str = "((?:[^"\\\\]|\\\\.)*)";`))[1].replace(/\\(.)/g, '$1');
  return [
    constant('crates/sikemux-drivers/src/server/gestures.rs', 'PERSONALITY'),
    constant('crates/sikemux-drivers/src/server/chat/native/claude/mod.rs', 'SHOWING_PAGES'),
  ].join('\n\n');
}

export async function runClaude({ model, search, dir, sandbox, servers, prompt, maxTurns, timeoutMs, at }) {
  const config = join(dir, 'agent', 'mcp.json');
  writeFileSync(config, JSON.stringify(servers, null, 1));
  const args = [
    '-p',
    prompt,
    '--model',
    model,
    '--output-format',
    'stream-json',
    '--verbose',
    `--mcp-config=${config}`,
    '--strict-mcp-config',
    '--permission-mode',
    'bypassPermissions',
    '--max-turns',
    String(maxTurns),
    '--no-session-persistence',
    '--append-system-prompt',
    sikemuxSystemLines(at),
  ];
  const env = {
    ...sandbox.env,
    CLAUDE_CODE_OAUTH_TOKEN: claudeToken(),
    ENABLE_TOOL_SEARCH: search ? 'true' : 'false',
    ENABLE_CLAUDEAI_MCP_SERVERS: 'false',
    DISABLE_AUTOUPDATER: '1',
    CLAUDE_CODE_DISABLE_FEEDBACK_SURVEY: '1',
  };
  const exit = await run({ command: CLAUDE, args, cwd: sandbox.repo, env, dir, timeoutMs });
  return { exit, ...readClaude(join(dir, 'transcript.jsonl')) };
}

export function canonical(name) {
  const server = name.match(SERVER_PREFIX);
  if (!server) return name;
  return server[1] === 'sikemux-tools' ? server[2] : `${server[1]}.${server[2]}`;
}

export function readClaude(path) {
  const calls = [];
  const byId = new Map();
  let reply = '';
  let result = null;
  let init = null;
  for (const line of readFileSync(path, 'utf8').split('\n')) {
    if (!line.trim()) continue;
    let event;
    try {
      event = JSON.parse(line);
    } catch {
      continue;
    }
    if (event.type === 'system' && event.subtype === 'init') init = event;
    if (event.type === 'assistant') {
      for (const block of event.message?.content ?? []) {
        if (block.type === 'tool_use') {
          const call = {
            id: block.id,
            tool: canonical(block.name),
            served: block.name.startsWith('mcp__sikemux-tools__'),
            args: block.input ?? {},
            batch: event.message.id,
            sub: Boolean(event.parent_tool_use_id),
          };
          calls.push(call);
          byId.set(block.id, call);
        }
        if (block.type === 'text' && !event.parent_tool_use_id) reply = block.text;
      }
    }
    if (event.type === 'user') {
      for (const block of event.message?.content ?? []) {
        if (block.type !== 'tool_result') continue;
        const call = byId.get(block.tool_use_id);
        if (!call) continue;
        call.error = Boolean(block.is_error);
        call.result = resultText(block.content).slice(0, 1500);
      }
    }
    if (event.type === 'result') result = event;
  }
  const usage = result?.usage ?? {};
  return {
    calls,
    reply: result?.result ?? reply,
    failed: result ? result.is_error && result.subtype !== 'error_max_turns' : true,
    stop: result?.subtype ?? 'no result',
    turns: result?.num_turns ?? 0,
    cost: result?.total_cost_usd ?? 0,
    tokens: {
      input: (usage.input_tokens ?? 0) + (usage.cache_read_input_tokens ?? 0) + (usage.cache_creation_input_tokens ?? 0),
      cached: usage.cache_read_input_tokens ?? 0,
      written: usage.cache_creation_input_tokens ?? 0,
      output: usage.output_tokens ?? 0,
    },
    toolCount: init?.tools?.length ?? 0,
  };
}

function resultText(content) {
  if (typeof content === 'string') return content;
  return (content ?? []).map((block) => (block.type === 'text' ? block.text : `[${block.type}]`)).join('\n');
}

function antigravityTokenFile() {
  const configured = process.env.TOOL_EVAL_ANTIGRAVITY_CONFIG;
  if (configured) {
    const file = join(configured, 'antigravity-cli', 'antigravity-oauth-token');
    if (existsSync(file)) return file;
    throw new Error(`No Antigravity oauth token found in ${file}`);
  }
  const home = homedir();
  const candidates = readdirSync(home)
    .filter((name) => name === '.gemini' || name.startsWith('.gemini-'))
    .map((name) => join(home, name, 'antigravity-cli', 'antigravity-oauth-token'))
    .filter((file) => existsSync(file) && statSync(file).size > 0)
    .sort((a, b) => statSync(b).mtimeMs - statSync(a).mtimeMs);
  if (candidates.length) return candidates[0];
  throw new Error('No Antigravity file-store oauth token found; sign in an added Antigravity account or set TOOL_EVAL_ANTIGRAVITY_CONFIG');
}

function acpServers(servers) {
  return Object.entries(servers.mcpServers ?? {}).map(([name, cfg]) => ({
    name,
    command: cfg.command,
    args: cfg.args ?? [],
    env: Object.entries(cfg.env ?? {}).map(([key, value]) => ({ name: key, value: String(value) })),
  }));
}

export async function runAntigravity({ model, dir, sandbox, servers, prompt, timeoutMs, gatewayInstructions }) {
  if (!AGY) throw new Error('Antigravity CLI (agy) is not installed');
  const geminiDir = join(sandbox.home, '.gemini');
  const tokenDest = join(geminiDir, 'antigravity-cli', 'antigravity-oauth-token');
  mkdirSync(join(geminiDir, 'antigravity-cli'), { recursive: true });
  copyFileSync(antigravityTokenFile(), tokenDest);
  chmodSync(tokenDest, 0o600);

  const env = {
    ...sandbox.env,
    AGY_CLI_FORCE_FILE_TOKEN_STORAGE: '1',
    AGY_CLI_DISABLE_AUTO_UPDATE: '1',
  };
  const profile = join(dir, 'sandbox.sb');
  const [program, argv] = sandboxed(profile, AGY, ['acp', '--dangerously-skip-permissions', '--gemini-dir', geminiDir]);
  const transcriptPath = join(dir, 'transcript.jsonl');
  const out = createWriteStream(transcriptPath);
  const err = createWriteStream(join(dir, 'stderr.log'));

  const exit = await new Promise((resolve) => {
    const child = spawn(program, argv, { cwd: sandbox.repo, env, stdio: ['pipe', 'pipe', 'pipe'], detached: true });
    groups.add(child.pid);
    child.stderr.pipe(err);

    let timedOut = false;
    let nextId = 1;
    let sessionId = null;
    let done = false;
    const pending = new Map();
    let buffer = '';

    const writeLine = (record) => out.write(`${JSON.stringify(record)}\n`);
    const send = (method, params) =>
      new Promise((res, rej) => {
        const id = nextId++;
        pending.set(id, { res, rej });
        child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id, method, params })}\n`);
      });

    const finish = (code) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      stopGroup(child.pid, 'SIGKILL');
      groups.delete(child.pid);
      if (sessionId) {
        const brainLog = join(geminiDir, 'antigravity-cli', 'brain', sessionId, '.system_generated', 'logs', 'transcript.jsonl');
        if (existsSync(brainLog)) {
          const stats = readAntigravityBrainUsage(brainLog);
          writeLine({ type: 'eval_brain_usage', sessionId, ...stats });
        }
      }
      out.end(() => err.end(() => resolve({ code, timedOut })));
    };

    const timer = setTimeout(() => {
      timedOut = true;
      stopGroup(child.pid, 'SIGTERM');
      setTimeout(() => stopGroup(child.pid, 'SIGKILL'), 5000);
    }, timeoutMs);

    child.stdout.on('data', (chunk) => {
      buffer += chunk.toString('utf8');
      let nl;
      while ((nl = buffer.indexOf('\n')) >= 0) {
        const line = buffer.slice(0, nl);
        buffer = buffer.slice(nl + 1);
        if (!line.trim()) continue;
        let msg;
        try {
          msg = JSON.parse(line);
        } catch {
          continue;
        }
        writeLine(msg);
        if (msg.id !== undefined && msg.method === 'session/request_permission') {
          const options = msg.params?.options ?? [];
          const pick = options.find((opt) => opt.kind === 'allow_once') ?? options[0];
          const outcome = pick ? { outcome: 'selected', optionId: pick.optionId } : { outcome: 'cancelled' };
          child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: { outcome } })}\n`);
          continue;
        }
        if (msg.id !== undefined && pending.has(msg.id)) {
          const { res, rej } = pending.get(msg.id);
          pending.delete(msg.id);
          if (msg.error) rej(new Error(msg.error.message ?? JSON.stringify(msg.error)));
          else res(msg.result);
        }
      }
    });

    child.on('close', (code) => finish(code));
    child.on('error', () => finish(1));

    (async () => {
      try {
        await send('initialize', {
          protocolVersion: 1,
          clientCapabilities: {},
          clientInfo: { name: 'sikemux-eval', version: '0.1.0' },
        });
        const meta = gatewayInstructions ? { antigravity: { systemPrompt: { append: gatewayInstructions } } } : undefined;
        const opened = await send('session/new', {
          cwd: sandbox.repo,
          mcpServers: acpServers(servers),
          ...(meta ? { _meta: meta } : {}),
        });
        sessionId = opened.sessionId;
        if (model) {
          await send('session/set_model', { sessionId, modelId: model });
        }
        const prompted = await send('session/prompt', {
          sessionId,
          prompt: [{ type: 'text', text: prompt }],
        });
        writeLine({ type: 'eval_prompt_result', result: prompted });
        child.kill('SIGTERM');
      } catch (error) {
        writeLine({ type: 'eval_error', message: error.message });
        child.kill('SIGTERM');
      }
    })();
  });

  return { exit, ...readAntigravity(transcriptPath, Object.keys(servers.mcpServers ?? {})) };
}

function readAntigravityBrainUsage(path) {
  let turns = 0;
  let input = 0;
  let cached = 0;
  let output = 0;
  for (const line of readFileSync(path, 'utf8').split('\n')) {
    if (!line.trim()) continue;
    let step;
    try {
      step = JSON.parse(line);
    } catch {
      continue;
    }
    if (step.type === 'PLANNER_RESPONSE') {
      turns += 1;
      input += (step.input_tokens ?? 0) + (step.cache_read_tokens ?? 0);
      cached += step.cache_read_tokens ?? 0;
      output += step.output_tokens ?? 0;
    }
  }
  return { turns, tokens: { input, cached, written: 0, output } };
}

function splitAgyMcp(rawName, servers) {
  const rest = rawName.startsWith('mcp_') ? rawName.slice(4) : rawName.startsWith('Run mcp_') ? rawName.slice(8) : null;
  if (!rest) return null;
  for (const server of servers) {
    const prefixes = [`${server}_`, `${server.replace(/[^A-Za-z0-9]/g, '_')}_`];
    for (const prefix of prefixes) {
      if (rest.startsWith(prefix)) return { server, tool: rest.slice(prefix.length) };
    }
  }
  return null;
}

function canonicalAgyCall(name, title, rawInput, servers) {
  const input = rawInput && typeof rawInput === 'object' ? { ...rawInput } : {};
  delete input.toolSummary;
  const mcp = splitAgyMcp(name ?? '', servers) ?? splitAgyMcp(title ?? '', servers);
  if (mcp) {
    if (mcp.server === 'sikemux-tools') {
      if (mcp.tool === 'call' && typeof input.name === 'string' && input.name.trim()) {
        const innerArgs = input.arguments && typeof input.arguments === 'object' && !Array.isArray(input.arguments) ? input.arguments : {};
        return { tool: input.name.trim(), served: true, args: innerArgs };
      }
      return { tool: mcp.tool, served: true, args: input };
    }
    return { tool: `${mcp.server}.${mcp.tool}`, served: false, args: input };
  }
  const builtIn = AGY_BUILT_IN[name] ?? name ?? 'unknown';
  if (builtIn === 'Bash') {
    return { tool: 'Bash', served: false, args: { command: input.CommandLine ?? input.command ?? '' } };
  }
  if (['Read', 'Edit', 'Write'].includes(builtIn) && input.Path) {
    return { tool: builtIn, served: false, args: { ...input, file_path: input.Path } };
  }
  return { tool: builtIn, served: false, args: input };
}

export function readAntigravity(path, servers = ['sikemux-tools']) {
  const calls = [];
  const byId = new Map();
  let reply = '';
  let stop = 'no result';
  let failed = true;
  let batch = 0;
  let inCalls = false;
  let turns = 0;
  let tokens = { input: 0, cached: 0, written: 0, output: 0 };

  for (const line of readFileSync(path, 'utf8').split('\n')) {
    if (!line.trim()) continue;
    let msg;
    try {
      msg = JSON.parse(line);
    } catch {
      continue;
    }
    if (msg.type === 'eval_prompt_result') {
      stop = msg.result?.stopReason ?? 'end_turn';
      failed = false;
      continue;
    }
    if (msg.type === 'eval_error') {
      stop = msg.message ?? 'error';
      failed = true;
      continue;
    }
    if (msg.type === 'eval_brain_usage') {
      turns = msg.turns ?? turns;
      tokens = msg.tokens ?? tokens;
      continue;
    }
    if (msg.method !== 'session/update') continue;
    const update = msg.params?.update;
    if (!update) continue;

    if (update.sessionUpdate === 'agent_message_chunk') {
      if (inCalls) {
        batch += 1;
        inCalls = false;
      }
      if (update.content?.type === 'text') reply += update.content.text;
    } else if (update.sessionUpdate === 'tool_call') {
      if (!inCalls) {
        batch += 1;
        inCalls = true;
      }
      const id = update.toolCallId ?? `agy-${calls.length}`;
      const rawInput = update.rawInput ?? update.args ?? {};
      const mapped = canonicalAgyCall(update.name, update.title, rawInput, servers);
      const call = { id, ...mapped, batch: `b${batch}`, sub: false, error: false, result: '' };
      calls.push(call);
      byId.set(id, call);
    } else if (update.sessionUpdate === 'tool_call_update') {
      const call = byId.get(update.toolCallId);
      if (!call) continue;
      if (update.rawInput || update.args) {
        const mapped = canonicalAgyCall(update.name ?? call.tool, update.title, update.rawInput ?? update.args, servers);
        if (mapped.tool && mapped.tool !== 'unknown') {
          call.tool = mapped.tool;
          call.served = mapped.served;
          call.args = mapped.args;
        }
      }
      if (update.status === 'failed') call.error = true;
      if (update.status === 'completed' || update.status === 'failed') inCalls = false;
      if (update.rawOutput?.output) call.result = String(update.rawOutput.output).slice(0, 1500);
      else if (Array.isArray(update.content)) {
        const text = update.content.map((block) => block.content?.text ?? block.text ?? '').filter(Boolean).join('\n');
        if (text) call.result = text.slice(0, 1500);
      }
    }
  }
  return {
    calls,
    reply,
    failed,
    stop,
    turns: turns || Math.max(1, batch),
    cost: 0,
    tokens,
    toolCount: 2,
  };
}
