import { join } from "node:path";

/**
 * Env vars stripped when launching `examples/film` so a throwaway capture never
 * inherits personal config roots, local model runner settings, or provider keys.
 */
export const FILM_STRIPPED_EXACT = new Set([
  "ZDOTDIR",
  "BASH_ENV",
  "ENV",
  "CDPATH",
  "GH_TOKEN",
  "GITHUB_TOKEN",
  "GH_ENTERPRISE_TOKEN",
  "GITHUB_ENTERPRISE_TOKEN",
  "GH_HOST",
  "GH_CONFIG_DIR",
  "GOOGLE_API_KEY",
  "HF_TOKEN",
  "HF_HOME",
  "NPM_TOKEN",
  "NODE_AUTH_TOKEN",
]);

export const FILM_STRIPPED_PREFIXES = [
  "XDG_",
  "OLLAMA_",
  "LMSTUDIO_",
  "OMLX_",
  "VLLM_",
  "MLX_",
  "LLAMACPP_",
  "LLAMA_CPP_",
  "LOCALAI_",
  "ANTHROPIC_",
  "CLAUDE_",
  "OPENAI_",
  "CODEX_",
  "GEMINI_",
  "GOOGLE_GENERATIVE_AI_",
  "OPENCODE_",
  "AGY_",
  "ANTIGRAVITY_",
  "COPILOT_",
  "CURSOR_",
  "KIMI_",
  "MINIMAX_",
  "ZHIPU_",
  "ZAI_",
  "ALIBABA_",
  "DASHSCOPE_",
  "ARK_",
  "XIAOMI_",
  "MIMO_",
  "STEPFUN_",
  "TENCENT_",
  "SYNTHETIC_",
  "OPENROUTER_",
  "BASETEN_",
  "TOGETHER_",
  "FIREWORKS_",
  "GROQ_",
  "CEREBRAS_",
  "DEEPSEEK_",
  "MOONSHOT_",
  "MISTRAL_",
  "AI_GATEWAY_",
  "XAI_",
  "HUGGINGFACE_",
  "AZURE_OPENAI_",
  "VERTEX_",
];

export function shouldStripFilmEnvKey(key) {
  if (key.startsWith("SIKEMUX_")) {
    return !key.startsWith("SIKEMUX_SANDBOX_");
  }
  if (FILM_STRIPPED_EXACT.has(key)) return true;
  return FILM_STRIPPED_PREFIXES.some((prefix) => key.startsWith(prefix));
}

/**
 * Builds an isolated env for `examples/film` under `work`.
 * Keeps `HOME` on the GPUI film process itself because `app/examples/film/world.rs`
 * uses it to filter host-home PATH entries out of spawned `sikemux-host` cores and
 * to resolve wallpaper/font paths; each throwaway core receives its own `HOME`
 * inside `work/run/home`.
 */
export function filmEnv(work, baseEnv = process.env) {
  const env = {};
  for (const [key, value] of Object.entries(baseEnv)) {
    if (value === undefined) continue;
    if (shouldStripFilmEnvKey(key)) continue;
    env[key] = value;
  }
  return {
    ...env,
    SIKEMUX_CONFIG_DIR: join(work, "config"),
    XDG_CONFIG_HOME: join(work, "xdg/config"),
    XDG_DATA_HOME: join(work, "xdg/data"),
    XDG_CACHE_HOME: join(work, "xdg/cache"),
    XDG_STATE_HOME: join(work, "xdg/state"),
    SIKEMUX_DISABLE_LOCAL_MODEL_DISCOVERY: "1",
    HISTFILE: "/dev/null",
    SAVEHIST: "0",
  };
}
