#!/usr/bin/env node
// The built core, started with --tools-mcp, must list its tools, serve its
// guide, and relay a browser call to a stand-in for the app over the harness socket.

import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { createHmac } from "node:crypto";
import { createServer } from "node:net";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const STATE = {
  url: "https://example.com",
  title: "Sikemux Browser Smoke",
  elements: "[0] <button> ready",
  text: "ready",
  tabs: [],
};
const EXPECTED_TOOLS = [
  "work",
  "ask",
  "message",
  "worker",
  "wait",
  "page",
  "call",
  "guide",
];
const EXPECTED_WORK_ACTIONS = ["create", "read", "claim", "update", "close"];
const EXPECTED_BROWSER_ACTIONS = ["navigate", "state", "click", "screenshot"];

const TOKEN = "smoke-token";

function fakeSikemux(received) {
  const server = createServer((socket) => {
    let frame = "";
    let greeted = false;
    socket.on("data", (chunk) => {
      frame += chunk;
      const newline = frame.indexOf("\n");
      if (newline < 0) return;
      const call = JSON.parse(frame.slice(0, newline));
      frame = frame.slice(newline + 1);
      if (!greeted) {
        greeted = true;
        const proof = createHmac("sha256", TOKEN)
          .update(`sikemux-cli-server\n${server.address().port}\n${call.nonce}`)
          .digest("hex");
        socket.write(`${JSON.stringify({ status: "hello", proof })}\n`);
        return;
      }
      received.push(call);
      const value = call.request?.method === "plugins.tools" ? [] : STATE;
      socket.end(`${JSON.stringify({ status: "result", value })}\n`);
    });
  });
  return new Promise((resolve) => {
    server.listen(0, "127.0.0.1", () => resolve(server));
  });
}

function session(core, environment) {
  const child = spawn(core, ["--tools-mcp"], {
    env: environment,
    stdio: ["pipe", "pipe", "inherit"],
  });
  const pending = new Map();
  let nextId = 0;
  createInterface({ input: child.stdout }).on("line", (line) => {
    const message = JSON.parse(line);
    pending.get(message.id)?.(message);
    pending.delete(message.id);
  });
  return {
    child,
    notify: (method) =>
      child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", method })}\n`),
    request(method, params) {
      const id = (nextId += 1);
      return new Promise((resolve, reject) => {
        const timeout = setTimeout(
          () => reject(new Error(`${method} timed out`)),
          30_000,
        );
        pending.set(id, (message) => {
          clearTimeout(timeout);
          if (message.error)
            reject(new Error(`${method}: ${message.error.message}`));
          else resolve(message.result);
        });
        child.stdin.write(
          `${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`,
        );
      });
    },
  };
}

async function exercise(core, environment, received) {
  const mcp = session(core, environment);
  try {
    const start = await mcp.request("initialize", {
      protocolVersion: "2025-06-18",
      capabilities: {},
      clientInfo: { name: "sikemux-smoke", version: "1" },
    });
    if (start.serverInfo?.name !== "sikemux-tools")
      throw new Error(`unexpected server: ${JSON.stringify(start.serverInfo)}`);
    mcp.notify("notifications/initialized");

    const listed = (await mcp.request("tools/list", {})).tools;
    const byName = new Map(listed.map((tool) => [tool.name, tool]));
    for (const expected of EXPECTED_TOOLS) {
      if (!byName.has(expected))
        throw new Error(`the core does not expose ${expected}`);
    }
    const workActions = new Set(
      byName.get("work")?.inputSchema?.properties?.action?.enum ?? [],
    );
    for (const action of EXPECTED_WORK_ACTIONS) {
      if (!workActions.has(action))
        throw new Error(`work does not expose action ${action}`);
    }

    const guide = await mcp.request("tools/call", {
      name: "guide",
      arguments: {},
    });
    if (
      guide.isError ||
      !guide.content[0].text.includes("Working inside Sikemux")
    )
      throw new Error("the core does not carry its guide");

    const browserSchema = await mcp.request("tools/call", {
      name: "guide",
      arguments: { tool: "browser" },
    });
    const browserSchemaText = browserSchema.content?.[0]?.text ?? "";
    if (browserSchema.isError || !browserSchemaText.includes("browser"))
      throw new Error(
        `guide did not return browser schema: ${JSON.stringify(browserSchema.content)}`,
      );
    for (const action of EXPECTED_BROWSER_ACTIONS) {
      if (!browserSchemaText.includes(action))
        throw new Error(`browser schema does not list action ${action}`);
    }

    const processSchema = await mcp.request("tools/call", {
      name: "guide",
      arguments: { tool: "process" },
    });
    if (
      processSchema.isError ||
      !processSchema.content[0].text.includes("process")
    )
      throw new Error(
        `guide did not return process schema: ${JSON.stringify(processSchema.content)}`,
      );

    const workRead = await mcp.request("tools/call", {
      name: "work",
      arguments: { action: "read" },
    });
    if (
      workRead.isError ||
      JSON.stringify(JSON.parse(workRead.content[0].text)) !==
        JSON.stringify(STATE)
    )
      throw new Error(
        `the core relayed the wrong direct answer: ${JSON.stringify(workRead.content)}`,
      );

    const workCall = received.find(
      (entry) => entry?.request?.method === "work.read",
    );
    if (
      workCall?.request?.method !== "work.read" ||
      workCall?.request?.agentId !== "agent-smoke" ||
      workCall?.token !== TOKEN
    )
      throw new Error(
        `the app did not receive the work call: ${JSON.stringify(received)}`,
      );

    const navigated = await mcp.request("tools/call", {
      name: "call",
      arguments: {
        name: "browser",
        arguments: { action: "navigate", url: "https://example.com" },
      },
    });
    if (
      navigated.isError ||
      JSON.stringify(JSON.parse(navigated.content[0].text)) !==
        JSON.stringify(STATE)
    )
      throw new Error(
        `the core relayed the wrong answer: ${JSON.stringify(navigated.content)}`,
      );

    const browserCall = received.find(
      (entry) => entry?.request?.method === "browser.navigate",
    );
    if (
      browserCall?.request?.method !== "browser.navigate" ||
      browserCall?.request?.agentId !== "agent-smoke" ||
      browserCall?.token !== TOKEN
    )
      throw new Error(
        `the app did not receive the browser call: ${JSON.stringify(received)}`,
      );

    const processRead = await mcp.request("tools/call", {
      name: "call",
      arguments: {
        name: "process",
        arguments: { action: "read", processId: "smoke" },
      },
    });
    if (
      processRead.isError ||
      JSON.stringify(JSON.parse(processRead.content[0].text)) !==
        JSON.stringify(STATE)
    )
      throw new Error(
        `the core relayed the wrong gateway answer: ${JSON.stringify(processRead.content)}`,
      );

    const processCall = received.find(
      (entry) => entry?.request?.method === "process.read",
    );
    if (
      processCall?.request?.method !== "process.read" ||
      processCall?.request?.agentId !== "agent-smoke" ||
      processCall?.token !== TOKEN
    )
      throw new Error(
        `the app did not receive the gateway process call: ${JSON.stringify(received)}`,
      );
  } finally {
    mcp.child.stdin.end();
    mcp.child.kill("SIGKILL");
  }
}

export async function smokeCore(core) {
  const received = [];
  const server = await fakeSikemux(received);
  const directory = mkdtempSync(join(tmpdir(), "sikemux-smoke-"));
  try {
    const endpoint = join(directory, "endpoint.json");
    writeFileSync(
      endpoint,
      JSON.stringify({
        protocol: 2,
        pid: process.pid,
        port: server.address().port,
        token: TOKEN,
        version: "smoke",
      }),
    );
    await exercise(
      core,
      {
        ...process.env,
        SIKEMUX_CLI_ENDPOINT: endpoint,
        SIKEMUX_PROJECT: directory,
        SIKEMUX_TOOLS_AGENT_ID: "agent-smoke",
      },
      received,
    );
  } finally {
    server.close();
    rmSync(directory, { recursive: true, force: true });
  }
}

if (process.argv[1]?.endsWith("smoke-core.mjs")) {
  const core = process.argv[2];
  if (!core) {
    console.error("usage: smoke-core.mjs <core>");
    process.exit(2);
  }
  try {
    await smokeCore(core);
    console.log("✓ core smoke passed");
  } catch (error) {
    console.error(`core smoke failed: ${error.message}`);
    process.exit(1);
  }
}
