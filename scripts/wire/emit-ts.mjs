import { BANNER, named, TS_ROOTS } from "./config.mjs";

function tsDocs(lines, indent = "") {
  if (lines.length === 0) return "";
  if (lines.length === 1) return `${indent}/** ${lines[0]} */\n`;
  return `${indent}/**\n${lines.map((line) => `${indent} * ${line}`.trimEnd()).join("\n")}\n${indent} */\n`;
}

/**
 * TypeScript for every client, which reads the core's JSON as it is: a `None` the
 * core sends is `null`, and a field it may leave out is optional. A field serde
 * fills in by default is optional too, since an older host leaves it out.
 */
export async function emitTypeScript(ctx) {
  const limits = ctx.limitValues
    .map(([name, product]) => `export const ${name} = ${product};`)
    .join("\n");
  const waits = ctx.waitValues
    .map(([name, seconds]) => `export const ${name} = ${seconds};`)
    .join("\n");
  const uris = (await ctx.uriValues())
    .map(([name, value]) => `export const ${name} = ${value};`)
    .join("\n");
  const extensionless = `export const EXTENSIONLESS: readonly string[] = [${await ctx.extensionlessNames()}];`;
  const preamble = `${limits}\n${waits}\n${uris}\n${extensionless}\n\n`;

  const tsType = (type) => {
    switch (type.kind) {
      case "string":
        return "string";
      case "literals":
        return type.values.map((v) => JSON.stringify(v)).join(" | ");
      case "bool":
        return "boolean";
      case "int":
      case "float":
        return "number";
      case "json":
        return "unknown";
      case "null":
        return "null";
      case "named":
        return type.name;
      case "list": {
        const of = tsType(type.of);
        return /[ |]/.test(of) ? `(${of})[]` : `${of}[]`;
      }
      case "map":
        return `Record<string, ${tsType(type.of)}>`;
      case "tuple":
        return `[${type.of.map(tsType).join(", ")}]`;
      case "option":
        return `${tsType(type.of)} | null`;
    }
  };
  const field = (f) => {
    const optional = f.mayBeAbsent || f.defaulted;
    const type = f.mayBeAbsent && f.type.kind === "option" ? f.type.of : f.type;
    return `${tsDocs(f.docs, "  ")}  ${f.name}${optional ? "?" : ""}: ${tsType(type)};`;
  };
  const tagged = (d) =>
    `${tsDocs(d.docs)}export type ${d.name} =\n${d.variants
      .map(
        (v) =>
          `${tsDocs(v.docs, "  ")}  | {\n  ${d.tag}: ${JSON.stringify(v.name)};\n${v.fields.map(field).join("\n")}\n}`,
      )
      .join("\n")};`;
  const wrapped = (d) =>
    `${tsDocs(d.docs)}export type ${d.name} =\n${d.variants
      .map((v) => `${tsDocs(v.docs, "  ")}  | { ${v.name}: ${tsType(v.type)} }`)
      .join("\n")};`;
  const untagged = (d) =>
    `${tsDocs(d.docs)}export type ${d.name} =\n${d.variants
      .map((v) =>
        v.fields
          ? `${tsDocs(v.docs, "  ")}  | {\n${v.fields.map(field).join("\n")}\n}`
          : `${tsDocs(v.docs, "  ")}  | ${tsType(v.type)}`,
      )
      .join("\n")};`;
  const declare = (d) =>
    d.kind === "untagged"
      ? untagged(d)
      : d.kind === "struct" && d.fields.length === 0
        ? `${tsDocs(d.docs)}export type ${d.name} = Record<string, never>;`
        : d.kind === "struct"
          ? `${tsDocs(d.docs)}export interface ${d.name} {\n${d.fields.map(field).join("\n")}\n}`
          : d.kind === "tagged"
            ? tagged(d)
            : d.kind === "wrapped"
              ? wrapped(d)
              : `${tsDocs(d.docs)}export type ${d.name} = ${[
                  ...d.variants
                    .filter((v) => !v.other)
                    .map((v) => JSON.stringify(v.name)),
                  ...(d.variants.some((v) => v.open) ? ["(string & {})"] : []),
                ].join(" | ")};`;

  const calls = ctx.coreCalls();
  const callMap = `/** The core's calls that name what they take and answer, by method. */\nexport interface CoreCalls {\n${calls
    .map(
      (call) =>
        `  ${JSON.stringify(call.method)}: { params: ${tsType(call.takes)}; answer: ${tsType(call.gives)} };`,
    )
    .join("\n")}\n}`;
  const used = calls.flatMap((call) => [
    ...named(call.takes),
    ...named(call.gives),
  ]);
  return `// ${BANNER}\n\n${preamble}${ctx
    .closure([...TS_ROOTS, ...used])
    .map(declare)
    .join("\n\n")}\n\n${callMap}\n\n`;
}
