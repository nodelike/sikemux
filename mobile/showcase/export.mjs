/*
 * Writes what the showcase's pretend Mac answers as one JSON file, for the iPhone app's showcase mode
 * to read: the device view, the host, its calls, and each chat as attaching it answers.
 *
 *   node showcase/export.mjs <out.json>
 */
import { execFileSync, spawn } from 'node:child_process';
import { readFileSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { pathToFileURL } from 'node:url';

const here = import.meta.dirname;
const root = resolve(here, '../..');
const out = resolve(process.argv[2] ?? 'showcase.json');

const markdownParser = execFileSync(
  join(root, 'scripts/bin/cargo'),
  ['build', '--quiet', '-p', 'sikemux-markdown', '--example', 'stdio', '--message-format=json'],
  { cwd: root, encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'], maxBuffer: 1 << 28 },
)
  .split('\n')
  .filter(Boolean)
  .map((line) => JSON.parse(line))
  .find((message) => message.reason === 'compiler-artifact' && message.target?.name === 'stdio' && message.executable)?.executable;
if (!markdownParser) throw new Error('cargo built no markdown parser');

const parser = spawn(markdownParser, [], { stdio: ['pipe', 'pipe', 'inherit'] });
const waiting = [];
createInterface({ input: parser.stdout }).on('line', (line) => waiting.shift()?.(JSON.parse(line)));
const parse = (text) =>
  new Promise((resolve) => {
    waiting.push(resolve);
    parser.stdin.write(`${JSON.stringify({ text, options: { gfm: true, fileLinks: true } })}\n`);
  });
globalThis.fetch = async (url, request) => {
  if (url !== '/showcase/markdown') throw new Error(`the export fetches nothing but markdown, not ${url}`);
  const trees = await Promise.all(JSON.parse(request.body).map(parse));
  return { json: async () => trees };
};

try {
  const [{ Device }, { RECORDED }] = await Promise.all([
    import(pathToFileURL(join(here, 'native.ts')).href),
    import(pathToFileURL(join(here, 'world.ts')).href),
  ]);
  let view;
  const connection = await new Device().connect('', {
    events: (events) => (view ??= JSON.parse(events[0].inner.viewJson)),
    closed() {},
  });
  await new Promise((resolve) => setTimeout(resolve, 0));
  const agents = [...view.workspace.agents.map((agent) => agent.id), ...RECORDED.map((chat) => chat.agentId)];
  const chats = {};
  for (const agentId of agents) {
    const attached = await connection.attachChat(agentId);
    if (attached.inner?.viewJson) chats[agentId] = JSON.parse(attached.inner.viewJson);
  }
  const calls = {};
  for (const method of ['questions', 'agentCatalog', 'agentUsages', 'readAgentUsages', 'closedAgents', 'agentSessions', 'codeHostTracked', 'browserTabs']) {
    calls[method] = JSON.parse(await connection.call(method, '{}'));
  }
  const page = readFileSync(join(root, 'film/scenes/tasks/invoice.jpg')).toString('base64');
  const frame = (data) => ({
    streamId: 'showcase-stream',
    tabId: 'tab-invoice',
    agentId: 'chat-dark-mode',
    seq: 1,
    changed: Boolean(data),
    width: 1440,
    height: 900,
    url: 'https://pay.acme.test/invoices/INV-2041',
    title: 'Invoice INV-2041',
    loading: false,
    canGoBack: true,
    canGoForward: false,
    ...(data && { mimeType: 'image/jpeg', data }),
  });
  calls.browserStreamStart = frame(page);
  calls.browserStreamNext = frame();
  const details = Object.fromEntries(RECORDED.map((chat) => [chat.agentId, chat.recorded.details]));
  const files = Object.assign({}, ...RECORDED.map((chat) => chat.recorded.files));
  const paired = JSON.parse(globalThis.sikemuxTestFiles.get('file:///document/paired-devices.json'));
  writeFileSync(out, JSON.stringify({ view, host: JSON.parse(await connection.host()), calls, chats, details, files, paired }));
  console.error(`wrote ${out}`);
} finally {
  parser.kill();
}
