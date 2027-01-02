import {
  cpSync,
  existsSync,
  mkdirSync,
  readdirSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { join, relative } from "node:path";

export function prepareSideDir(outDir, side) {
  mkdirSync(outDir, { recursive: true });
  rmSync(join(outDir, side), { recursive: true, force: true });
}

export function pictures(folder) {
  if (!existsSync(folder)) return [];
  return readdirSync(folder).flatMap((name) => {
    const path = join(folder, name);
    if (statSync(path).isDirectory()) return pictures(path);
    return /\.(png|jpg)$/.test(name) ? [path] : [];
  });
}

export function writeComparison({
  out,
  kept,
  title,
  platform,
  macScenes = [],
}) {
  const after = pictures(join(out, "after"))
    .map((path) => relative(join(out, "after"), path))
    .sort();
  const externalScenes = new Set(
    macScenes.filter((scene) => scene.external).map((scene) => scene.name),
  );
  const sceneOf = (name) => name.split(/[/\\]/)[0];
  const isExternal = (name) => externalScenes.has(sceneOf(name));

  if (platform === "mac") {
    const existingBeforeScenes = new Set(
      [...new Set(after.map(sceneOf))].filter(
        (scene) => pictures(join(out, "before", scene)).length > 0,
      ),
    );
    for (const name of after) {
      if (
        !isExternal(name) &&
        !existingBeforeScenes.has(sceneOf(name)) &&
        existsSync(join(kept, name))
      ) {
        cpSync(join(kept, name), join(out, "before", name));
      }
    }
  } else if (pictures(join(out, "before")).length === 0) {
    for (const name of after) {
      if (existsSync(join(kept, name))) {
        cpSync(join(kept, name), join(out, "before", name));
      }
    }
  }

  for (const name of after) {
    if (!isExternal(name)) cpSync(join(out, "after", name), join(kept, name));
  }

  const pairs = after
    .map((name) => {
      const before = existsSync(join(out, "before", name))
        ? `<img src="before/${name}">`
        : "<p>No before: no picture was taken under this name yet.</p>";
      return `<h2>${name}</h2><h3>Before</h3>${before}<h3>After</h3><img src="after/${name}">`;
    })
    .join("\n");

  writeFileSync(
    join(out, "compare.html"),
    `<!doctype html><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>Before and after</title>
<style>body{margin:24px;background:#111;color:#ddd;font:14px system-ui}img{width:100%;display:block}h2{margin-top:40px}h3{color:#999;font-weight:500}</style>
<h1>${title}</h1>\n${pairs}\n`,
  );
}
