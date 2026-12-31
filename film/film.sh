#!/usr/bin/env bash
# Films a scene of the GPUI app for posts: builds a dev core, the stand-in Claude and the film
# example, plays film/scenes/<scene>.film offscreen on a throwaway core, then lays the sounds
# (and music, with --music) under it.
#   film/film.sh <scene> [--draft] [--blur] [--music [track]] [--out clip.mp4]
#   film/film.sh <scene> --stills 1.5,4 [--grid]     pictures at those seconds, to film/out/<scene>/
#   film/film.sh <scene> --snaps [--out folder]       only the scene's snap pictures of the window
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd -P)"
GPUI="$ROOT/app"
export PATH="$HOME/.cargo/bin:$PATH"

say() { printf '\033[35m›\033[0m %s\n' "$*"; }
fail() { printf '\033[31m✗\033[0m %s\n' "$*" >&2; exit 1; }

scene="${1:-}"
[[ -n "$scene" && -f "$ROOT/film/scenes/$scene.film" ]] ||
  fail "usage: film/film.sh <scene> [...]; scenes: $(cd "$ROOT/film/scenes" && ls *.film | sed 's/\.film$//' | tr '\n' ' ')"
shift

draft=0 blur=0 music="" stills="" snaps=0 grid=0 out=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --draft) draft=1; shift ;;
    --blur) blur=1; shift ;;
    --grid) grid=1; shift ;;
    --stills) stills="$2"; shift 2 ;;
    --snaps) snaps=1; shift ;;
    --out) out="$2"; shift 2 ;;
    --music)
      if [[ -n "${2:-}" && "$2" != --* ]]; then music="$2"; shift 2
      else music="$ROOT/marketing/x/music/launch-bed.m4a"; shift; fi ;;
    *) fail "unknown option: $1" ;;
  esac
done
command -v ffmpeg >/dev/null || fail "ffmpeg is needed (brew install ffmpeg)"

say "building the core, the stand-in agents and the film"
cargo build --quiet --manifest-path "$ROOT/Cargo.toml" \
  -p sikemux-host -p sikemux-core --bin sikemux-host --bin sikemux-fake-claude \
  --bin sikemux-fake-acp-agent --bin sikemux-fake-codex \
  --features sikemux-core/host-addresses-file,sikemux-host/stand-in-sign-ins
cargo build --quiet --manifest-path "$GPUI/Cargo.toml" --example film --features drive
if grep -qE '^(signed-in|host)\b' "$ROOT/film/scenes/$scene.film"; then
  pnpm install --silent --frozen-lockfile --prefer-offline --dir "$ROOT/server"
fi
bin="$ROOT/target/debug"

work="$(mktemp -d -t sxfilm)"
trap 'rm -rf "$work"' EXIT
# Keep browser history, XDG roots, and model discovery isolated from the host machine.
mkdir -p "$work/config" "$work/xdg/config" "$work/xdg/data" "$work/xdg/cache" "$work/xdg/state"
run_film() {
  (
    local var
    for var in $(compgen -e); do
      case "$var" in
        SIKEMUX_SANDBOX_*) ;;
        SIKEMUX_*|XDG_*|ZDOTDIR|BASH_ENV|ENV|CDPATH|\
        GH_TOKEN|GITHUB_TOKEN|GH_ENTERPRISE_TOKEN|GITHUB_ENTERPRISE_TOKEN|GH_HOST|GH_CONFIG_DIR|\
        OLLAMA_*|LMSTUDIO_*|OMLX_*|VLLM_*|MLX_*|LLAMACPP_*|LLAMA_CPP_*|LOCALAI_*|\
        ANTHROPIC_*|CLAUDE_*|OPENAI_*|CODEX_*|GEMINI_*|GOOGLE_API_KEY|GOOGLE_GENERATIVE_AI_*|\
        OPENCODE_*|AGY_*|ANTIGRAVITY_*|COPILOT_*|CURSOR_*|\
        KIMI_*|MINIMAX_*|ZHIPU_*|ZAI_*|ALIBABA_*|DASHSCOPE_*|ARK_*|XIAOMI_*|MIMO_*|\
        STEPFUN_*|TENCENT_*|SYNTHETIC_*|OPENROUTER_*|BASETEN_*|TOGETHER_*|FIREWORKS_*|\
        GROQ_*|CEREBRAS_*|DEEPSEEK_*|MOONSHOT_*|MISTRAL_*|AI_GATEWAY_*|XAI_*|\
        HUGGINGFACE_*|HF_TOKEN|HF_HOME|AZURE_OPENAI_*|VERTEX_*|NPM_TOKEN|NODE_AUTH_TOKEN)
          unset "$var"
          ;;
      esac
    done
    mkdir -p "$work/run/home"
    export HOME="$(cd "$work/run/home" && pwd -P)"
    export SIKEMUX_CONFIG_DIR="$work/config"
    export XDG_CONFIG_HOME="$work/xdg/config"
    export XDG_DATA_HOME="$work/xdg/data"
    export XDG_CACHE_HOME="$work/xdg/cache"
    export XDG_STATE_HOME="$work/xdg/state"
    export SIKEMUX_DISABLE_LOCAL_MODEL_DISCOVERY="1"
    export HISTFILE="/dev/null"
    export SAVEHIST="0"
    exec "$bin/examples/film" "$@"
  )
}
folder="$ROOT/film/out/$scene"
mkdir -p "$folder"
printf 'Signature: 8a477f597d28d172789f06886806bc55\n' >"$ROOT/film/out/CACHEDIR.TAG"

wallpaper="${FILM_WALLPAPER:-$HOME/wallpaper/midnight-garden.jpeg}"
wallpaper_args=()
if [[ -f "$wallpaper" ]]; then
  sips -s format png "$wallpaper" --out "$work/wallpaper.png" >/dev/null
  wallpaper_args=(--wallpaper "$work/wallpaper.png")
fi

args=(
  "$ROOT/film/scenes/$scene.film"
  --core "$bin/sikemux-host" --claude "$bin/sikemux-fake-claude"
  --work "$work/run" --lockup "$ROOT/brand/wordmark/lockup-white-2048.png" --world "$ROOT/film/world.json"
  "${wallpaper_args[@]}"
)
[[ $draft == 1 ]] && args+=(--draft)
[[ $blur == 1 ]] && args+=(--blur)
[[ $grid == 1 ]] && args+=(--grid)

if [[ $snaps == 1 ]]; then
  run_film "${args[@]}" --stills "" --out "${out:-$folder}"
  exit
fi

if [[ -n "$stills" ]]; then
  run_film "${args[@]}" --stills "$stills" --out "$folder"
  exit
fi

if [[ -z "$out" ]]; then
  if [[ $draft == 0 && -d "$ROOT/marketing/x/posts" ]]; then
    out="$ROOT/marketing/x/posts/$scene/clip.mp4"
  else
    out="$folder/clip.mp4"
  fi
fi
mkdir -p "$(dirname "$out")"
silent="$folder/silent.mp4"
events="$folder/events.json"
run_film "${args[@]}" --out "$silent" --events "$events"

if [[ -d "$ROOT/marketing/x/sfx" ]]; then
  say "laying the sound under it"
  mix=(node "$ROOT/film/mix.mjs" "$silent" "$events" "$out")
  [[ -n "$music" ]] && mix+=(--music "$music")
  "${mix[@]}"
else
  cp "$silent" "$out"
  say "no marketing/x/sfx here, so the clip is silent"
fi
say "wrote $out"
