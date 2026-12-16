import { execFileSync } from "node:child_process";
import {
  createReadStream,
  existsSync,
  readdirSync,
  readFileSync,
} from "node:fs";
import { homedir } from "node:os";
import { extname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { sentryVitePlugin } from "@sentry/vite-plugin";
import react from "@vitejs/plugin-react";
import { defineConfig, type Plugin } from "vite";

import { previews } from "./previews.ts";

const repo = fileURLToPath(new URL("../..", import.meta.url));
const WASM = join(
  repo,
  "target/wasm32-unknown-unknown/release/sikemux_markdown_wasm.wasm",
);
const TYPES: Record<string, string> = {
  ".woff2": "font/woff2",
  ".svg": "image/svg+xml",
  ".json": "application/json",
  ".wasm": "application/wasm",
};

/** Builds the core's markdown parser for the browser. Needs rustup's cargo, which reads rust-toolchain.toml. */
function buildMarkdown() {
  const rustup = join(homedir(), ".cargo/bin");
  execFileSync(
    "cargo",
    [
      "build",
      "-p",
      "sikemux-markdown-wasm",
      "--target",
      "wasm32-unknown-unknown",
      "--release",
    ],
    {
      cwd: repo,
      stdio: "inherit",
      env: {
        ...process.env,
        PATH: existsSync(rustup)
          ? `${rustup}:${process.env.PATH ?? ""}`
          : process.env.PATH,
      },
    },
  );
}

/** Files the chat view loads by address that live outside public/: the markdown parser and the app's fonts. */
function chatFiles(): Map<string, string> {
  const files = new Map<string, string>([["markdown.wasm", WASM]]);
  const fonts = join(repo, "shared/fonts");
  for (const name of readdirSync(fonts))
    if (extname(name) === ".woff2")
      files.set(`fonts/${name}`, join(fonts, name));
  return files;
}

function chatAssets(): Plugin {
  return {
    name: "sikemux-chat-assets",
    buildStart() {
      buildMarkdown();
    },
    configureServer(server) {
      buildMarkdown();
      const files = chatFiles();
      server.middlewares.use((request, response, next) => {
        const path = new URL(request.url ?? "/", "http://app").pathname.slice(
          1,
        );
        const file = files.get(path);
        if (!file) return next();
        response.setHeader(
          "content-type",
          TYPES[extname(file)] ?? "application/octet-stream",
        );
        createReadStream(file).pipe(response);
      });
    },
    generateBundle() {
      for (const [fileName, file] of chatFiles())
        this.emitFile({ type: "asset", fileName, source: readFileSync(file) });
    },
  };
}

/** On `vite` with VITE_STAND_IN_CLERK set, signs in a made-up person from the API's stand-in sign-in instead of Clerk. Never in a build. */
function standInClerk(): Plugin {
  const standIn = fileURLToPath(new URL("dev/clerk.tsx", import.meta.url));
  return {
    name: "sikemux-stand-in-clerk",
    apply: (_, { command }) =>
      command === "serve" && Boolean(process.env.VITE_STAND_IN_CLERK),
    enforce: "pre",
    async resolveId(source, importer) {
      if (source !== "@clerk/react" || importer === standIn) return null;
      return standIn;
    },
  };
}

/** Sends the release's source maps to Sentry, when CI builds it with the token to. They are never served. */
function sentrySourceMaps() {
  const disabled = process.env.TELEMETRY_DISABLED?.trim().toLowerCase();
  if (
    disabled === "1" ||
    disabled === "true" ||
    disabled === "yes" ||
    disabled === "on"
  )
    return null;
  const authToken = process.env.SENTRY_AUTH_TOKEN;
  const release = process.env.VITE_SENTRY_RELEASE;
  if (!authToken || !release) return null;
  return sentryVitePlugin({
    org: "nodelike",
    project: "sikemux-web",
    authToken,
    release: { name: release, setCommits: false },
    telemetry: false,
    // Sentry being down must not hold back a deploy; that release's traces stay minified.
    errorHandler: (error) =>
      console.warn(`Sentry upload failed: ${error.message}`),
  });
}

export default defineConfig({
  plugins: [
    standInClerk(),
    react(),
    chatAssets(),
    previews(),
    sentrySourceMaps(),
  ],
  resolve: {
    alias: [{ find: /^@shared\//, replacement: `${join(repo, "shared")}/` }],
    dedupe: ["react", "react-dom"],
  },
  server: { port: 5173, strictPort: true, fs: { allow: [repo] } },
  build: { sourcemap: "hidden" },
});
