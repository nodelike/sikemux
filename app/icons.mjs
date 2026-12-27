#!/usr/bin/env node
// Writes the icons the GPUI screens draw as SVG files, by rendering shared/ui/Icons.tsx,
// the set the phone and the notch draw too. The plugin and service marks, outcome marks,
// the database mark and phone QR code in assets/icons are kept as they are.

import { mkdir, readFile, writeFile } from "node:fs/promises";
import { resolve } from "node:path";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { typescriptLoader } from "../scripts/lib/generated.mjs";
import {
  normalizeSvgRoot,
  replaceOklchWithHex,
} from "../scripts/lib/icon-ir.mjs";

const crate = import.meta.dirname;
const root = resolve(crate, "..");
const out = resolve(crate, "assets/icons");

const ICONS = "/shared/ui/Icons.tsx";
const BATTERY_BOLT = "M14.6 -1.6 L8.4 7.4 H12.6 L11.4 14.6 L17.6 5.6 H13.4 Z";

/** File name → the module, its export and the props it is drawn with. */
const DRAWN = {
  logo: [ICONS, "Logo"],
  plus: [ICONS, "IconPlus"],
  folder: [ICONS, "IconFolder"],
  "panel-left": [ICONS, "IconPanelLeft"],
  "panel-right": [ICONS, "IconPanelRight"],
  "panel-bottom": [ICONS, "IconPanelBottom"],
  search: [ICONS, "IconSearch"],
  terminal: [ICONS, "IconTerminal"],
  globe: [ICONS, "IconGlobe"],
  earth: [ICONS, "IconEarth"],
  stack: [ICONS, "IconStack"],
  agent: [ICONS, "IconAgent"],
  file: [ICONS, "IconFile"],
  table: [ICONS, "IconTable"],
  editor: [ICONS, "IconEditor"],
  git: [ICONS, "IconGit"],
  board: [ICONS, "IconBoard"],
  check: [ICONS, "IconCheck"],
  grip: [ICONS, "IconGrip"],
  share: [ICONS, "IconShare"],
  send: [ICONS, "IconSend"],
  more: [ICONS, "IconMore"],
  eye: [ICONS, "IconEye"],
  close: [ICONS, "IconClose"],
  chevron: [ICONS, "IconChevron"],
  "arrow-down": [ICONS, "IconArrowDown"],
  copy: [ICONS, "IconCopy"],
  "copy-plus": [ICONS, "IconCopyPlus"],
  reply: [ICONS, "IconReply"],
  wrap: [ICONS, "IconWrap"],
  text: [ICONS, "IconText"],
  "clipboard-paste": [ICONS, "IconClipboardPaste"],
  "text-select": [ICONS, "IconTextSelect"],
  undo: [ICONS, "IconUndo"],
  inbox: [ICONS, "IconInbox"],
  "log-in": [ICONS, "IconLogIn"],
  "log-out": [ICONS, "IconLogOut"],
  settings: [ICONS, "IconSettings"],
  command: [ICONS, "IconCommand"],
  contrast: [ICONS, "IconContrast"],
  focus: [ICONS, "IconFocus"],
  snip: [ICONS, "IconSnip"],
  pencil: [ICONS, "IconPencil"],
  server: [ICONS, "IconServer"],
  cpu: [ICONS, "IconCpu"],
  "memory-stick": [ICONS, "IconMemoryStick"],
  "hard-drive": [ICONS, "IconHardDrive"],
  window: [ICONS, "IconWindow"],
  claude: [ICONS, "IconClaude"],
  hermes: [ICONS, "IconHermes"],
  pi: [ICONS, "IconPi"],
  opencode: [ICONS, "IconOpenCode"],
  grok: [ICONS, "IconGrok"],
  run: [ICONS, "IconRun"],
  stop: [ICONS, "IconStop"],
  pause: [ICONS, "IconPause"],
  refresh: [ICONS, "IconRefresh"],
  laptop: [ICONS, "IconLaptop"],
  plug: [ICONS, "IconPlug"],
  "pull-request": [ICONS, "IconPullRequest"],
  shield: [ICONS, "IconShield"],
  "shield-bolt": [ICONS, "IconShieldBolt"],
  "arrow-up": [ICONS, "IconArrowUp"],
  mic: [ICONS, "IconMic"],
  "mic-off": [ICONS, "IconMicOff"],
  captions: [ICONS, "IconCaptions"],
  "file-plus": [ICONS, "IconFilePlus"],
  "folder-plus": [ICONS, "IconFolderPlus"],
  "collapse-all": [ICONS, "IconCollapseAll"],
  aws: [ICONS, "IconAws"],
  rundeck: [ICONS, "IconRundeck"],
  activity: [ICONS, "IconActivity"],
  book: [ICONS, "IconBook"],
  bookmark: [ICONS, "IconBookmark"],
  user: [ICONS, "IconUser"],
  users: [ICONS, "IconUsers"],
  building: [ICONS, "IconBuilding"],
  home: [ICONS, "IconHome"],
  briefcase: [ICONS, "IconBriefcase"],
  flask: [ICONS, "IconFlask"],
  star: [ICONS, "IconStar"],
  "star-fill": [ICONS, "IconStarFill"],
  heart: [ICONS, "IconHeart"],
  bolt: [ICONS, "IconBolt"],
  leaf: [ICONS, "IconLeaf"],
  cube: [ICONS, "IconCube"],
  music: [ICONS, "IconMusic"],
  camera: [ICONS, "IconCamera"],
  video: [ICONS, "IconVideo"],
  click: [ICONS, "IconClick"],
  clock: [ICONS, "IconClock"],
  history: [ICONS, "IconHistory"],
  code: [ICONS, "IconCode"],
  dashboard: [ICONS, "IconDashboard"],
  download: [ICONS, "IconDownload"],
  highlighter: [ICONS, "IconHighlighter"],
  "home-button": [ICONS, "IconHomeButton"],
  hourglass: [ICONS, "IconHourglass"],
  flame: [ICONS, "IconFlame"],
  snowflake: [ICONS, "IconSnowflake"],
  bell: [ICONS, "IconBell"],
  gauge: [ICONS, "IconGauge"],
  volume: [ICONS, "IconVolume"],
  issue: [ICONS, "IconIssue"],
  keyboard: [ICONS, "IconKeyboard"],
  link: [ICONS, "IconLink"],
  "log-lines": [ICONS, "IconLogLines"],
  message: [ICONS, "IconMessage"],
  mouse: [ICONS, "IconMouse"],
  move: [ICONS, "IconMove"],
  network: [ICONS, "IconNetwork"],
  panel: [ICONS, "IconPanel"],
  phone: [ICONS, "IconPhone"],
  pinch: [ICONS, "IconPinch"],
  pointer: [ICONS, "IconPointer"],
  record: [ICONS, "IconRecord"],
  resize: [ICONS, "IconResize"],
  minimize: [ICONS, "IconMinimize"],
  rocket: [ICONS, "IconRocket"],
  "hand-off": [ICONS, "IconHandOff"],
  rotate: [ICONS, "IconRotate"],
  resume: [ICONS, "IconResume"],
  restore: [ICONS, "IconRestore"],
  wand: [ICONS, "IconWand"],
  replace: [ICONS, "IconReplace"],
  pin: [ICONS, "IconPin"],
  "pin-off": [ICONS, "IconPinOff"],
  power: [ICONS, "IconPower"],
  coffee: [ICONS, "IconCoffee"],
  "square-plus": [ICONS, "IconSquarePlus"],
  status: [ICONS, "IconStatus"],
  steps: [ICONS, "IconSteps"],
  swipe: [ICONS, "IconSwipe"],
  tabs: [ICONS, "IconTabs"],
  presentation: [ICONS, "IconPresentation"],
  "chart-column": [ICONS, "IconChartColumn"],
  puzzle: [ICONS, "IconPuzzle"],
  tap: [ICONS, "IconTap"],
  "touch-path": [ICONS, "IconTouchPath"],
  trash: [ICONS, "IconTrash"],
  eraser: [ICONS, "IconEraser"],
  unlink: [ICONS, "IconUnlink"],
  upload: [ICONS, "IconUpload"],
  warning: [ICONS, "IconWarning"],
  "info-circle": [ICONS, "IconInfo"],
  "check-circle": [ICONS, "IconCircleCheck"],
  "alert-circle": [ICONS, "IconCircleAlert"],
  waterfall: [ICONS, "IconWaterfall"],
  workflow: [ICONS, "IconWorkflow"],
  wrench: [ICONS, "IconWrench"],
  timer: [ICONS, "IconTimer"],
  actions: [ICONS, "IconActions"],
  "arrow-left": [ICONS, "IconArrowLeft"],
  "arrow-right": [ICONS, "IconArrowRight"],
  lightbulb: [ICONS, "IconLightbulb"],
  forward: [ICONS, "IconForward"],
  "bolt-fill": [ICONS, "IconBoltFill"],
  checkout: [ICONS, "IconCheckout"],
  commit: [ICONS, "IconCommit"],
  "list-todo": [ICONS, "IconListTodo"],
  "circle-moving": [ICONS, "IconCircleMoving"],
  "circle-dashed": [ICONS, "IconCircleDashed"],
  "circle-slash": [ICONS, "IconCircleSlash"],
  "expand-all": [ICONS, "IconExpandAll"],
  fetch: [ICONS, "IconFetch"],
  image: [ICONS, "IconImage"],
  issues: [ICONS, "IconIssue"],
  lock: [ICONS, "IconLock"],
  merge: [ICONS, "IconMerge"],
  gavel: [ICONS, "IconGavel"],
  minus: [ICONS, "IconMinus"],
  pull: [ICONS, "IconPull"],
  push: [ICONS, "IconPush"],
  releases: [ICONS, "IconTag"],
  sort: [ICONS, "IconSort"],
  sparkle: [ICONS, "IconSparkle"],
  stash: [ICONS, "IconStash"],
  tablet: [ICONS, "IconTablet"],
  tag: [ICONS, "IconTag"],
  viewport: [ICONS, "IconViewport"],
  // The marks of a toast, named as GPUI Kit's notifications ask for them.
  info: [ICONS, "IconInfoMark"],
  "circle-check": [ICONS, "IconCheck"],
  "circle-x": [ICONS, "IconExclamation"],
  "triangle-alert": [ICONS, "IconWarning"],
};
/** Marks the app draws as pictures of their own, copied as they are. */
const PICTURES = {
  codex: "shared/assets/agent-logos/codex.svg",
  omp: "shared/assets/agent-logos/omp.svg",
  muse: "shared/assets/agent-logos/muse.svg",
  antigravity: "shared/assets/agent-logos/antigravity.svg",
  empryo: "shared/assets/agent-logos/empryo.svg",
};
/** Marks with colours of their own beside a part in the text's colour, which a
 * picture cannot follow, so that part takes the rail's body ink. */
const MIXED = { aws: "#acabb4" };

const server = await typescriptLoader();
try {
  await mkdir(out, { recursive: true });
  for (const [file, [module, name, props = {}]] of Object.entries(DRAWN)) {
    const component = (await server.ssrLoadModule(module))[name];
    const markup = normalizeSvgRoot(
      renderToStaticMarkup(createElement(component, { size: 16, ...props })),
    ).replaceAll("currentColor", MIXED[file] ?? "currentColor");
    await writeFile(resolve(out, `${file}.svg`), `${markup}\n`);
  }
  for (const [file, path] of Object.entries(PICTURES))
    await writeFile(
      resolve(out, `${file}.svg`),
      replaceOklchWithHex(await readFile(resolve(root, path), "utf8")),
    );
  const bolt = (extra) =>
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="7 -3 12 19" fill="currentColor"><path d="${BATTERY_BOLT}"${extra}></path></svg>\n`;
  const chevron = await readFile(resolve(out, "chevron.svg"), "utf8");
  await writeFile(
    resolve(out, "chevron-down.svg"),
    chevron.replace(
      /^(<svg[^>]*>)(.*)(<\/svg>)/s,
      '$1<g transform="rotate(90 12 12)">$2</g>$3',
    ),
  );
  await writeFile(resolve(out, "battery-bolt.svg"), bolt(""));
  await writeFile(
    resolve(out, "battery-bolt-gap.svg"),
    bolt(' stroke="currentColor" stroke-width="2.4" stroke-linejoin="round"'),
  );
} finally {
  await server.close();
}
