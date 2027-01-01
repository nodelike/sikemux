import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";
import { spawn, type ChildProcessWithoutNullStreams } from "node:child_process";
import { createInterface } from "node:readline";

type JsonObject = Record<string, unknown>;
type PendingRequest = {
  resolve: (value: JsonObject) => void;
  reject: (error: Error) => void;
  timer: ReturnType<typeof setTimeout>;
};

class McpClient {
  private readonly child: ChildProcessWithoutNullStreams;
  private readonly pending = new Map<number, PendingRequest>();
  private nextId = 1;

  constructor(command: string, args: string[]) {
    this.child = spawn(command, args, {
      env: process.env,
      stdio: ["pipe", "pipe", "pipe"],
    });
    this.child.stderr.pipe(process.stderr);
    createInterface({ input: this.child.stdout }).on("line", (line) =>
      this.receive(line),
    );
    this.child.on("error", (error) => this.fail(error));
    this.child.on("exit", (code, signal) =>
      this.fail(
        new Error(
          `sikemux-tools exited with ${signal ?? code ?? "unknown status"}`,
        ),
      ),
    );
  }

  private receive(line: string): void {
    let message: JsonObject;
    try {
      message = JSON.parse(line) as JsonObject;
    } catch {
      return;
    }
    if (typeof message.id !== "number") return;
    const pending = this.pending.get(message.id);
    if (!pending) return;
    this.pending.delete(message.id);
    clearTimeout(pending.timer);
    if (message.error && typeof message.error === "object") {
      const error = message.error as JsonObject;
      pending.reject(
        new Error(
          typeof error.message === "string"
            ? error.message
            : "MCP request failed",
        ),
      );
      return;
    }
    pending.resolve((message.result as JsonObject | undefined) ?? {});
  }

  private fail(error: Error): void {
    for (const pending of this.pending.values()) {
      clearTimeout(pending.timer);
      pending.reject(error);
    }
    this.pending.clear();
  }

  notify(method: string, params: JsonObject = {}): void {
    this.child.stdin.write(
      `${JSON.stringify({ jsonrpc: "2.0", method, params })}\n`,
    );
  }

  request(
    method: string,
    params: JsonObject = {},
    signal?: AbortSignal,
  ): Promise<JsonObject> {
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      const abort = () => {
        this.pending.delete(id);
        clearTimeout(timer);
        this.notify("notifications/cancelled", {
          requestId: id,
          reason: "cancelled by Pi",
        });
        reject(
          signal?.reason instanceof Error
            ? signal.reason
            : new Error("MCP request cancelled"),
        );
      };
      const timer = setTimeout(() => {
        this.pending.delete(id);
        signal?.removeEventListener("abort", abort);
        reject(new Error(`MCP ${method} timed out`));
      }, 75_000);
      this.pending.set(id, {
        resolve: (value) => {
          signal?.removeEventListener("abort", abort);
          resolve(value);
        },
        reject: (error) => {
          signal?.removeEventListener("abort", abort);
          reject(error);
        },
        timer,
      });
      signal?.addEventListener("abort", abort, { once: true });
      if (signal?.aborted) {
        clearTimeout(timer);
        abort();
        return;
      }
      this.child.stdin.write(
        `${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`,
      );
    });
  }

  stop(): void {
    this.child.kill();
  }
}

function firstSentence(text: string): string {
  const end = text.search(/\.(\s|$)/);
  return end === -1 ? text : text.slice(0, end + 1);
}

function contentFrom(
  result: JsonObject,
): Array<
  | { type: "text"; text: string }
  | { type: "image"; data: string; mimeType: string }
> {
  if (!Array.isArray(result.content))
    return [{ type: "text", text: JSON.stringify(result) }];
  return result.content.flatMap((block) => {
    if (!block || typeof block !== "object") return [];
    const value = block as JsonObject;
    if (value.type === "text" && typeof value.text === "string")
      return [{ type: "text" as const, text: value.text }];
    if (
      value.type === "image" &&
      typeof value.data === "string" &&
      typeof value.mimeType === "string"
    ) {
      return [
        { type: "image" as const, data: value.data, mimeType: value.mimeType },
      ];
    }
    return [];
  });
}

const TOOL_PERMISSION = "sikemux-tool-permission";
const READ_ONLY_TOOLS = new Set(["read", "grep", "find", "ls", "tool_search"]);
const SIKEMUX_TOOL_PREFIX = "mcp__sikemux-tools__";
const MCP_TOOL_PREFIXES = [SIKEMUX_TOOL_PREFIX, "mcp_sikemux-tools_"];

function normalizeToolName(name: string): string {
  let out = name.trim();
  for (;;) {
    const prefix = MCP_TOOL_PREFIXES.find((candidate) =>
      out.startsWith(candidate),
    );
    if (!prefix) break;
    out = out.slice(prefix.length).trim();
  }
  return out.replaceAll(".", "_");
}

function parseCallArguments(
  raw: unknown,
): { ok: true; args: Record<string, unknown> } | { ok: false } {
  if (raw === undefined || raw === null) {
    return { ok: true, args: {} };
  }
  if (typeof raw === "object" && !Array.isArray(raw)) {
    return { ok: true, args: raw as Record<string, unknown> };
  }
  if (typeof raw === "string") {
    const trimmed = raw.trim();
    if (!trimmed) return { ok: true, args: {} };
    try {
      const parsed: unknown = JSON.parse(trimmed);
      if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
        return { ok: true, args: parsed as Record<string, unknown> };
      }
    } catch {
      return { ok: false };
    }
  }
  return { ok: false };
}

function processRunsCommand(args: Record<string, unknown>): boolean {
  const hasCommand =
    typeof args.command === "string"
      ? args.command.trim().length > 0
      : args.command !== undefined && args.command !== null;
  if (hasCommand) return true;
  const action = typeof args.action === "string" ? args.action.trim() : "";
  // Fail closed on `process`: only explicit read/stop with no `command` skip confirmation.
  return action !== "read" && action !== "stop";
}

function waitRunsCommand(args: Record<string, unknown>): boolean {
  if (typeof args.check === "string") {
    return args.check.trim().length > 0;
  }
  return args.check !== undefined && args.check !== null;
}

export function runsCommand(
  tool: string,
  input: Record<string, unknown>,
): boolean {
  const short = normalizeToolName(tool);
  switch (short) {
    case "process_start":
    case "process_restart":
    case "sikemux_drive":
      return true;
    case "process":
      return processRunsCommand(input);
    case "wait_schedule":
    case "wait":
      return waitRunsCommand(input);
    case "call": {
      const target =
        typeof input.name === "string" ? normalizeToolName(input.name) : "";
      if (
        target === "process_start" ||
        target === "process_restart" ||
        target === "sikemux_drive"
      ) {
        return true;
      }
      if (
        target === "process" ||
        target === "wait_schedule" ||
        target === "wait"
      ) {
        const parsed = parseCallArguments(input.arguments);
        if (!parsed.ok) return true;
        return target === "process"
          ? processRunsCommand(parsed.args)
          : waitRunsCommand(parsed.args);
      }
      return false;
    }
    default:
      return false;
  }
}

/**
 * Pi leaves permissions to its extensions. A chat starts Pi with the mode in
 * its environment, which a terminal does not, where Pi runs as it always has.
 */
function askBeforeTools(pi: ExtensionAPI, initial: string): void {
  let mode = initial;
  pi.registerCommand("sikemux-permission-mode", {
    description: "Sikemux's chat changes its permission mode with this",
    handler: async (args) => {
      mode = args.trim();
    },
  });
  pi.on("tool_call", async (event, ctx) => {
    if (
      mode === "bypass" ||
      READ_ONLY_TOOLS.has(event.toolName) ||
      (event.toolName.startsWith(SIKEMUX_TOOL_PREFIX) &&
        !runsCommand(event.toolName, event.input))
    )
      return;
    const allowed = await ctx.ui.confirm(
      TOOL_PERMISSION,
      JSON.stringify({
        toolCallId: event.toolCallId,
        toolName: event.toolName,
        input: event.input,
      }),
      { signal: ctx.signal },
    );
    if (!allowed)
      return { block: true, reason: `${event.toolName} was declined in Sikemux.` };
  });
  let trustChecked = false;
  pi.on("before_agent_start", (_event, ctx) => {
    if (trustChecked) return;
    trustChecked = true;
    if (ctx.isProjectTrusted?.() !== false) return;
    ctx.ui.notify(
      `Pi skipped this project's settings, extensions, skills and prompts because ${ctx.cwd} is not trusted. Run pi in that folder, use /trust, then start a new chat.`,
      "warning",
    );
  });
}

function registerConnectedProviders(pi: ExtensionAPI): void {
  const providers = process.env.SIKEMUX_MODEL_PROVIDERS;
  if (!providers) return;
  for (const { id, apiKey, ...config } of JSON.parse(providers) as Array<
    { id: string; apiKey: string } & Parameters<
      ExtensionAPI["registerProvider"]
    >[1]
  >) {
    pi.registerProvider(id, { ...config, apiKey: process.env[apiKey] });
  }
}

export default async function sikemuxBrowser(pi: ExtensionAPI): Promise<void> {
  registerConnectedProviders(pi);
  const permissions = process.env.SIKEMUX_PI_PERMISSIONS;
  delete process.env.SIKEMUX_PI_PERMISSIONS;
  if (permissions) askBeforeTools(pi, permissions);
  const command = process.env.SIKEMUX_TOOLS_MCP_COMMAND;
  if (!command) return;
  let args: string[];
  try {
    const parsed = JSON.parse(
      process.env.SIKEMUX_TOOLS_MCP_ARGS ?? "[]",
    ) as unknown;
    if (
      !Array.isArray(parsed) ||
      parsed.some((value) => typeof value !== "string")
    )
      throw new Error("invalid MCP arguments");
    args = parsed;
  } catch (error) {
    console.error(
      `[sikemux-tools] ${error instanceof Error ? error.message : String(error)}`,
    );
    return;
  }

  const client = new McpClient(command, args);
  let instructions = "";
  try {
    const initialized = await client.request("initialize", {
      protocolVersion: "2025-03-26",
      capabilities: {},
      clientInfo: { name: "sikemux-pi", version: "1" },
    });
    if (typeof initialized.instructions === "string") {
      instructions = initialized.instructions.trim();
    }
    client.notify("notifications/initialized");
    const listed = await client.request("tools/list");
    const tools = Array.isArray(listed.tools) ? listed.tools : [];
    for (const rawTool of tools) {
      if (!rawTool || typeof rawTool !== "object") continue;
      const tool = rawTool as JsonObject;
      if (typeof tool.name !== "string") continue;
      const name = tool.name;
      const registered = permissions ? SIKEMUX_TOOL_PREFIX + name : name;
      const description =
        typeof tool.description === "string"
          ? tool.description
          : `Sikemux browser tool ${name}`;
      const inputSchema =
        tool.inputSchema && typeof tool.inputSchema === "object"
          ? (tool.inputSchema as JsonObject)
          : { type: "object" };
      pi.registerTool({
        name: registered,
        label: name.replaceAll("_", " "),
        description,
        promptSnippet: firstSentence(description),
        parameters: Type.Unsafe(inputSchema),
        async execute(_toolCallId, params, signal) {
          const result = await client.request(
            "tools/call",
            { name, arguments: params as JsonObject },
            signal,
          );
          const content = contentFrom(result);
          if (result.isError === true) {
            throw new Error(
              content
                .map((block) =>
                  block.type === "text" ? block.text : "browser image error",
                )
                .join("\n"),
            );
          }
          return {
            content,
            details: { server: "sikemux-tools", tool: name },
          };
        },
      });
    }
  } catch (error) {
    client.stop();
    console.error(
      `[sikemux-tools] ${error instanceof Error ? error.message : String(error)}`,
    );
    return;
  }
  if (instructions) {
    pi.on("before_agent_start", (event) => ({
      systemPrompt: `${event.systemPrompt}\n\n${instructions}`,
    }));
  }
  pi.on("session_shutdown", async () => client.stop());
}
