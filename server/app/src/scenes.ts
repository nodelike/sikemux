import { hashOf } from "@sikemux/protocol/avatar";

/** The colours an org's drawn picture uses, read from the tokens in kit/theme.css. */
export type Scene = {
  tint: string;
  alt: string;
  bright: string;
  deep: string;
};

export type SceneName =
  | "you"
  | "blue"
  | "rose"
  | "moss"
  | "amber"
  | "teal"
  | "plan"
  | "sign"
  | `brand-${string}`;

const ORG_SCENES = ["blue", "rose", "moss", "amber", "teal", "plan"] as const;

export function colours(token: string): string[] {
  return getComputedStyle(document.documentElement)
    .getPropertyValue(token)
    .trim()
    .split(/\s+/)
    .filter(Boolean);
}

export function sceneOf(name: SceneName): Scene {
  const named = colours(`--scene-${name}`);
  const [tint = "", alt = "", bright = "", deep = ""] = named.length
    ? named
    : colours("--scene-you");
  return { tint, alt, bright, deep };
}

export function orgScene(orgId: string): SceneName {
  return ORG_SCENES[hashOf(orgId) % ORG_SCENES.length] ?? "teal";
}
