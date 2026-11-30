import { createServer } from 'node:net';
import { spawn } from 'node:child_process';
import { appendFileSync } from 'node:fs';
import { join } from 'node:path';
import { BASE_PATH, sandboxed } from './sandbox.mjs';

// The tool server runs outside the agent's sandbox, so nothing the agent runs can start a Sikemux binary.
// Every tools/call that reaches it is written to `log`, whichever surface the agent called it from.
export async function startTools({ host, endpoint, sandbox, profile, log, gateway = false, omitInstructions = false }) {
  const servers = new Set();
  const hostArgs = ['--tools-mcp', ...(gateway ? ['--gateway'] : []), ...(omitInstructions ? ['--omit-instructions'] : [])];
  const server = createServer((socket) => {
    const tools = spawn(...sandboxed(profile, host, hostArgs), {
      env: {
        HOME: sandbox.home,
        USER: process.env.USER,
        PATH: BASE_PATH,
        SIKEMUX_TOOLS_AGENT_ID: 'agent-eval-self',
        SIKEMUX_CLI_ENDPOINT: endpoint,
        SIKEMUX_PROJECT: sandbox.repo,
      },
      stdio: ['pipe', 'pipe', 'ignore'],
    });
    servers.add(tools);
    const asked = new Map();
    socket.pipe(tools.stdin);
    tools.stdout.pipe(socket);
    eachMessage(socket, (message) => {
      if (message.method === 'tools/call' && message.id !== undefined) {
        const rawTool = message.params?.name;
        const rawArgs = message.params?.arguments ?? {};
        if (gateway && rawTool === 'call' && typeof rawArgs?.name === 'string' && rawArgs.name.trim()) {
          const innerArgs = rawArgs.arguments && typeof rawArgs.arguments === 'object' && !Array.isArray(rawArgs.arguments) ? rawArgs.arguments : {};
          asked.set(message.id, { at: Date.now(), tool: rawArgs.name.trim(), args: innerArgs, gateway: true });
        } else {
          asked.set(message.id, { at: Date.now(), tool: rawTool, args: rawArgs });
        }
      }
    });
    eachMessage(tools.stdout, (message) => {
      const call = message.id !== undefined && asked.get(message.id);
      if (!call) return;
      asked.delete(message.id);
      const result = message.result ?? {};
      const text = (result.content ?? []).map((block) => (block.type === 'text' ? block.text : `[${block.type}]`)).join('\n');
      appendFileSync(log, `${JSON.stringify({ ...call, error: Boolean(message.error || result.isError), result: (text || message.error?.message || '').slice(0, 1500) })}\n`);
    });
    socket.on('error', () => {});
    tools.stdin.on('error', () => {});
    socket.on('close', () => tools.kill('SIGKILL'));
    tools.on('exit', () => {
      servers.delete(tools);
      socket.destroy();
    });
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  return {
    port: server.address().port,
    config: { command: process.execPath, args: [join(import.meta.dirname, 'relay.mjs'), String(server.address().port)] },
    close() {
      for (const tools of servers) tools.kill('SIGKILL');
      server.close();
    },
  };
}

function eachMessage(stream, onMessage) {
  let buffer = '';
  stream.on('data', (chunk) => {
    buffer += chunk;
    let newline;
    while ((newline = buffer.indexOf('\n')) >= 0) {
      const line = buffer.slice(0, newline);
      buffer = buffer.slice(newline + 1);
      try {
        onMessage(JSON.parse(line));
      } catch {}
    }
  });
}

// Queries the real `sikemux-host --tools-mcp --gateway` once to obtain the exact gateway
// instructions and plugin-inclusive tool summary for Antigravity's `systemPrompt.append`.
export function readGatewayInstructions({ host, endpoint, sandbox, profile }) {
  return new Promise((resolve, reject) => {
    const tools = spawn(...sandboxed(profile, host, ['--tools-mcp', '--gateway']), {
      env: {
        HOME: sandbox.home,
        USER: process.env.USER,
        PATH: BASE_PATH,
        SIKEMUX_TOOLS_AGENT_ID: 'agent-eval-self',
        SIKEMUX_CLI_ENDPOINT: endpoint,
        SIKEMUX_PROJECT: sandbox.repo,
      },
      stdio: ['pipe', 'pipe', 'ignore'],
    });
    let baseInstructions = '';
    let settled = false;
    const done = (error, text) => {
      if (settled) return;
      settled = true;
      tools.kill('SIGKILL');
      if (error) reject(error);
      else resolve(text);
    };
    const timer = setTimeout(() => done(new Error('timed out reading gateway instructions')), 10_000);
    eachMessage(tools.stdout, (message) => {
      if (message.id === 1) {
        baseInstructions = message.result?.instructions ?? '';
        tools.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', method: 'notifications/initialized', params: {} })}\n`);
        tools.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id: 2, method: 'tools/call', params: { name: 'guide', arguments: {} } })}\n`);
      } else if (message.id === 2) {
        clearTimeout(timer);
        const blocks = message.result?.content ?? [];
        const listed = blocks.find((block) => block.type === 'text' && block.text.startsWith('Available Sikemux tools'))?.text;
        const summary = listed ? listed.split('\n').slice(1).join('\n') : '';
        const marker = '\n\nAvailable Sikemux tools:\n';
        const head = baseInstructions.includes(marker) ? baseInstructions.slice(0, baseInstructions.indexOf(marker)) : baseInstructions;
        done(null, summary ? `${head}${marker}${summary}` : baseInstructions);
      }
    });
    tools.on('error', (error) => {
      clearTimeout(timer);
      done(error);
    });
    tools.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'initialize', params: { protocolVersion: '2025-11-25', capabilities: {}, clientInfo: { name: 'eval', version: '0.1.0' } } })}\n`);
  });
}
