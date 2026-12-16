import {
  BANNER,
  fail,
  named,
  PHONE_ROOTS,
  renameAll,
  TS_ROOTS,
  upperFirst,
  WIRE,
  words,
} from "./config.mjs";

const kotlinCase = (name) =>
  words(name.replaceAll("-", "_")).join("_").toUpperCase();

const KOTLIN_KEYWORDS = new Set(
  "as break class continue do else false for fun if in interface is null object package return super this throw true try typealias typeof val var when while".split(
    " ",
  ),
);

const kotlinIdent = (name) =>
  KOTLIN_KEYWORDS.has(name) ? `\`${name}\`` : name;

const kotlinSafeDoc = (line) =>
  line.replaceAll("/*", "/ *").replaceAll("*/", "* /");

const kotlinKDoc = (lines, indent = "") => {
  if (lines.length === 0) return "";
  if (lines.length === 1) return `${indent}/** ${kotlinSafeDoc(lines[0])} */\n`;
  return `${indent}/**\n${lines.map((line) => `${indent} * ${kotlinSafeDoc(line)}`.trimEnd()).join("\n")}\n${indent} */\n`;
};

const kotlinClassName = (key, where) => {
  const cleaned = key.replace(/\(.*$/s, "");
  const camel = /^[a-zA-Z][A-Za-z0-9]*$/.test(cleaned)
    ? cleaned
    : renameAll(cleaned.replaceAll("-", "_"), "camelCase");
  if (!/^[a-zA-Z][A-Za-z0-9]*$/.test(camel))
    fail(`${where}: ${key} is no Kotlin class name`);
  return upperFirst(camel);
};

const kotlinPropName = (key, where) => {
  const cleaned = key.replace(/\(.*$/s, "");
  const name = /^[a-z][A-Za-z0-9]*$/.test(cleaned)
    ? cleaned
    : renameAll(cleaned.replaceAll("-", "_"), "camelCase");
  if (!/^[a-z][A-Za-z0-9]*$/.test(name))
    fail(`${where}: ${key} is no Kotlin property name`);
  return name;
};

/**
 * Kotlin for the native Android app: @Immutable @Serializable types matching all
 * Rust wire types and serde tagged/wrapped/untagged/string enums with unknown
 * fallbacks so older builds never crash on newer cores, plus typed PhoneCall
 * descriptors and LIMITS/WAITS/URIS/EXTENSIONLESS constants.
 */
export async function emitPhoneKotlin(ctx) {
  const pkg = "com.nodelike.sikemux.core";
  const calls = ctx.coreCalls();
  const declarations = ctx.closure([
    ...TS_ROOTS,
    ...PHONE_ROOTS,
    ...calls.flatMap((call) => [...named(call.takes), ...named(call.gives)]),
  ]);

  const unique = (names, where) => {
    const twice = names.find((name, index) => names.indexOf(name) !== index);
    if (twice) fail(`${where} has two ${twice} in Kotlin`);
  };

  const ktType = (type, shadowed = new Set()) => {
    switch (type.kind) {
      case "string":
      case "literals":
        return shadowed.has("String") ? "kotlin.String" : "String";
      case "bool":
        return shadowed.has("Boolean") ? "kotlin.Boolean" : "Boolean";
      case "int":
        return shadowed.has("Long") ? "kotlin.Long" : "Long";
      case "float":
        return shadowed.has("Double") ? "kotlin.Double" : "Double";
      case "json":
        return shadowed.has("JsonElement")
          ? "kotlinx.serialization.json.JsonElement"
          : "JsonElement";
      case "null":
        return shadowed.has("WireNull") ? `${pkg}.WireNull` : "WireNull";
      case "named":
        return shadowed.has(type.name) ? `${pkg}.${type.name}` : type.name;
      case "list": {
        const listName = shadowed.has("List")
          ? "kotlin.collections.List"
          : "List";
        return `${listName}<${ktType(type.of, shadowed)}>`;
      }
      case "map": {
        const mapName = shadowed.has("Map") ? "kotlin.collections.Map" : "Map";
        const keyName = shadowed.has("String") ? "kotlin.String" : "String";
        return `${mapName}<${keyName}, ${ktType(type.of, shadowed)}>`;
      }
      case "option":
        if (type.of.kind === "option")
          fail("Kotlin cannot tell null from absent in Option<Option<_>>");
        return `${ktType(type.of, shadowed)}?`;
      case "tuple": {
        if (type.of.length !== 2)
          fail(`Kotlin reads pairs, not ${type.of.length}-tuples`);
        const pairName = shadowed.has("WirePair")
          ? `${pkg}.WirePair`
          : "WirePair";
        return `${pairName}<${type.of.map((t) => ktType(t, shadowed)).join(", ")}>`;
      }
      default:
        fail(`Kotlin cannot read ${type.kind}`);
    }
  };

  const propDecl = (f, where, indent, shadowed) => {
    const prop = kotlinPropName(f.name, where);
    const rawType = ktType(f.type, shadowed);
    const nullable = f.type.kind === "option" || f.mayBeAbsent || f.defaulted;
    const finalType =
      nullable && !rawType.endsWith("?") ? `${rawType}?` : rawType;
    const defaultVal = nullable ? " = null" : "";
    const serialAttr =
      prop !== f.name
        ? `${indent}@SerialName(${JSON.stringify(f.name)})\n`
        : "";
    return `${kotlinKDoc(f.docs, indent)}${serialAttr}${indent}val ${kotlinIdent(prop)}: ${finalType}${defaultVal},`;
  };

  const structDecl = (
    name,
    docs,
    fields,
    where,
    indent = "",
    supertypes = "",
    shadowed = new Set(),
  ) => {
    unique(
      fields.map((f) => kotlinPropName(f.name, where)),
      where,
    );
    const inner = `${indent}    `;
    if (fields.length === 0) {
      return `${kotlinKDoc(docs, indent)}${indent}@Immutable\n${indent}@Serializable\n${indent}class ${name}${supertypes} {\n${inner}override fun equals(other: Any?): Boolean = other is ${name}\n${inner}override fun hashCode(): Int = ${JSON.stringify(name)}.hashCode()\n${inner}override fun toString(): String = ${JSON.stringify(`${name}()`)}\n${indent}}`;
    }
    return `${kotlinKDoc(docs, indent)}${indent}@Immutable\n${indent}@Serializable\n${indent}data class ${name}(\n${fields.map((f) => propDecl(f, where, inner, shadowed)).join("\n")}\n${indent})${supertypes}`;
  };

  const stringsDecl = (d) => {
    const open = d.variants.find((v) => v.open);
    const fallback = d.variants.find((v) => v.other && !v.open);
    const known = d.variants.filter((v) => !v.other);
    const serializerName = `${d.name}Serializer`;
    if (!open) {
      const entries = known.map((v) => ({
        ...v,
        kt: kotlinCase(v.name),
      }));
      const unknownName = fallback
        ? kotlinCase(fallback.name)
        : entries.some((e) => e.kt === "UNKNOWN")
          ? "UNRECOGNISED"
          : "UNKNOWN";
      const unknownWire = fallback ? fallback.name : "";
      unique([...entries.map((e) => e.kt), unknownName], d.name);
      return `${kotlinKDoc(d.docs)}@Immutable
@Serializable(with = ${serializerName}::class)
enum class ${d.name}(val wire: String) {
${entries
  .map(
    (e) =>
      `${kotlinKDoc(e.docs, "    ")}    @SerialName(${JSON.stringify(e.name)})\n    ${e.kt}(${JSON.stringify(e.name)}),`,
  )
  .join("\n")}
    /** One added after this build. */
    ${unknownName}(${JSON.stringify(unknownWire)});

    companion object {
        fun fromWire(value: String): ${d.name} = entries.firstOrNull { it.wire == value } ?: ${unknownName}
    }
}

object ${serializerName} : KSerializer<${d.name}> {
    override val descriptor: SerialDescriptor =
        PrimitiveSerialDescriptor(${JSON.stringify(`${pkg}.${d.name}`)}, PrimitiveKind.STRING)

    override fun deserialize(decoder: Decoder): ${d.name} = ${d.name}.fromWire(decoder.decodeString())

    override fun serialize(encoder: Encoder, value: ${d.name}) = encoder.encodeString(value.wire)
}`;
    }
    const variants = known.map((v) => ({
      ...v,
      kt: kotlinClassName(v.name, d.name),
    }));
    const otherClass = kotlinClassName(open.name, d.name);
    unique([...variants.map((v) => v.kt), otherClass], d.name);
    return `${kotlinKDoc(d.docs)}@Immutable
@Serializable(with = ${serializerName}::class)
sealed interface ${d.name} {
    val wire: String

${variants
  .map(
    (v) =>
      `${kotlinKDoc(v.docs, "    ")}    @Immutable\n    data object ${v.kt} : ${d.name} {\n        override val wire: String = ${JSON.stringify(v.name)}\n    }`,
  )
  .join("\n\n")}

${kotlinKDoc(open.docs, "    ")}    @Immutable
    data class ${otherClass}(override val wire: String) : ${d.name}

    companion object {
        fun fromWire(value: String): ${d.name} = when (value) {
${variants.map((v) => `            ${JSON.stringify(v.name)} -> ${v.kt}`).join("\n")}
            else -> ${otherClass}(value)
        }
    }
}

object ${serializerName} : KSerializer<${d.name}> {
    override val descriptor: SerialDescriptor =
        PrimitiveSerialDescriptor(${JSON.stringify(`${pkg}.${d.name}`)}, PrimitiveKind.STRING)

    override fun deserialize(decoder: Decoder): ${d.name} = ${d.name}.fromWire(decoder.decodeString())

    override fun serialize(encoder: Encoder, value: ${d.name}) = encoder.encodeString(value.wire)
}`;
  };

  const taggedDecl = (d) => {
    const serializerName = `${d.name}Serializer`;
    const variants = d.variants.map((v) => ({
      ...v,
      kt: kotlinClassName(v.name, d.name),
    }));
    const unknownClass = variants.some((v) => v.kt === "Unknown")
      ? "Unrecognised"
      : "Unknown";
    unique([...variants.map((v) => v.kt), unknownClass], d.name);
    const shadowed = new Set([...variants.map((v) => v.kt), unknownClass]);
    const subtypes = variants.map((v) =>
      v.fields.length === 0
        ? `${kotlinKDoc(v.docs, "    ")}    @Immutable\n    data object ${v.kt} : ${d.name}`
        : structDecl(
            v.kt,
            v.docs,
            v.fields,
            `${d.name}::${v.name}`,
            "    ",
            ` : ${d.name}`,
            shadowed,
          ),
    );
    const decodeCases = variants.map((v) =>
      v.fields.length === 0
        ? `            ${JSON.stringify(v.name)} -> ${d.name}.${v.kt}`
        : `            ${JSON.stringify(v.name)} -> jsonDecoder.json.decodeFromJsonElement(${d.name}.${v.kt}.serializer(), obj)`,
    );
    const encodeCases = variants.map((v) =>
      v.fields.length === 0
        ? `            ${d.name}.${v.kt} -> jsonEncoder.encodeJsonElement(\n                buildJsonObject { put(${JSON.stringify(d.tag)}, JsonPrimitive(${JSON.stringify(v.name)})) },\n            )`
        : `            is ${d.name}.${v.kt} -> {\n                val encoded = jsonEncoder.json.encodeToJsonElement(${d.name}.${v.kt}.serializer(), value).jsonObject\n                jsonEncoder.encodeJsonElement(\n                    JsonObject(\n                        buildMap(encoded.size + 1) {\n                            put(${JSON.stringify(d.tag)}, JsonPrimitive(${JSON.stringify(v.name)}))\n                            putAll(encoded)\n                        },\n                    ),\n                )\n            }`,
    );
    return `${kotlinKDoc(d.docs)}@Immutable
@Serializable(with = ${serializerName}::class)
sealed interface ${d.name} {
${subtypes.join("\n\n")}

    /** One added after this build, by its \`${d.tag}\`. */
    @Immutable
    data class ${unknownClass}(val tag: String) : ${d.name}
}

object ${serializerName} : KSerializer<${d.name}> {
    override val descriptor: SerialDescriptor =
        buildClassSerialDescriptor(${JSON.stringify(`${pkg}.${d.name}`)})

    override fun deserialize(decoder: Decoder): ${d.name} {
        val jsonDecoder = decoder.asJsonDecoder()
        val obj = jsonDecoder.decodeJsonElement().jsonObject
        val tag = obj[${JSON.stringify(d.tag)}]?.jsonPrimitive?.contentOrNull
            ?: throw SerializationException(${JSON.stringify(`${d.name} missing ${d.tag}`)})
        return when (tag) {
${decodeCases.join("\n")}
            else -> ${d.name}.${unknownClass}(tag)
        }
    }

    override fun serialize(encoder: Encoder, value: ${d.name}) {
        val jsonEncoder = encoder.asJsonEncoder()
        when (value) {
${encodeCases.join("\n")}
            is ${d.name}.${unknownClass} -> jsonEncoder.encodeJsonElement(
                buildJsonObject { put(${JSON.stringify(d.tag)}, JsonPrimitive(value.tag)) },
            )
        }
    }
}`;
  };

  const wrappedDecl = (d) => {
    const serializerName = `${d.name}Serializer`;
    const variants = d.variants.map((v) => ({
      ...v,
      kt: kotlinClassName(v.name, d.name),
    }));
    const unknownClass = variants.some((v) => v.kt === "Unknown")
      ? "Unrecognised"
      : "Unknown";
    unique([...variants.map((v) => v.kt), unknownClass], d.name);
    const shadowed = new Set([...variants.map((v) => v.kt), unknownClass]);
    const subtypes = variants.map(
      (v) =>
        `${kotlinKDoc(v.docs, "    ")}    @Immutable\n    data class ${v.kt}(val value: ${ktType(v.type, shadowed)}) : ${d.name}`,
    );
    const decodeCases = variants.map((v) => {
      const valueExpr =
        v.type.kind === "json"
          ? "entry.value"
          : `jsonDecoder.json.decodeFromJsonElement<${ktType(v.type)}>(entry.value)`;
      return `            ${JSON.stringify(v.name)} -> ${d.name}.${v.kt}(${valueExpr})`;
    });
    const encodeCases = variants.map((v) => {
      const valueExpr =
        v.type.kind === "json"
          ? "value.value"
          : `jsonEncoder.json.encodeToJsonElement<${ktType(v.type)}>(value.value)`;
      return `            is ${d.name}.${v.kt} -> jsonEncoder.encodeJsonElement(\n                buildJsonObject { put(${JSON.stringify(v.name)}, ${valueExpr}) },\n            )`;
    });
    return `${kotlinKDoc(d.docs)}@Immutable
@Serializable(with = ${serializerName}::class)
sealed interface ${d.name} {
${subtypes.join("\n\n")}

    /** One added after this build, by its key. */
    @Immutable
    data class ${unknownClass}(val key: String) : ${d.name}
}

object ${serializerName} : KSerializer<${d.name}> {
    override val descriptor: SerialDescriptor =
        buildClassSerialDescriptor(${JSON.stringify(`${pkg}.${d.name}`)})

    override fun deserialize(decoder: Decoder): ${d.name} {
        val jsonDecoder = decoder.asJsonDecoder()
        val obj = jsonDecoder.decodeJsonElement().jsonObject
        val entry = obj.entries.firstOrNull()
            ?: throw SerializationException(${JSON.stringify(`${d.name} names no variant`)})
        return when (entry.key) {
${decodeCases.join("\n")}
            else -> ${d.name}.${unknownClass}(entry.key)
        }
    }

    override fun serialize(encoder: Encoder, value: ${d.name}) {
        val jsonEncoder = encoder.asJsonEncoder()
        when (value) {
${encodeCases.join("\n")}
            is ${d.name}.${unknownClass} -> jsonEncoder.encodeJsonElement(
                buildJsonObject { put(value.key, JsonNull) },
            )
        }
    }
}`;
  };

  const untaggedDecl = (d) => {
    const serializerName = `${d.name}Serializer`;
    const variants = d.variants.map((v) => ({
      ...v,
      kt: kotlinClassName(v.name, d.name),
    }));
    unique(
      variants.map((v) => v.kt),
      d.name,
    );
    const shadowed = new Set(variants.map((v) => v.kt));
    const subtypes = variants.map((v) =>
      v.fields
        ? structDecl(
            v.kt,
            v.docs,
            v.fields,
            `${d.name}::${v.name}`,
            "    ",
            ` : ${d.name}`,
            shadowed,
          )
        : `${kotlinKDoc(v.docs, "    ")}    @Immutable\n    data class ${v.kt}(val value: ${ktType(v.type, shadowed)}) : ${d.name}`,
    );
    const decodeAttempts = variants.map((v) => {
      if (v.fields) {
        return `        if (element is JsonObject) {\n            try {\n                return jsonDecoder.json.decodeFromJsonElement(${d.name}.${v.kt}.serializer(), element)\n            } catch (_: SerializationException) {\n            }\n        }`;
      }
      if (v.type.kind === "string" || v.type.kind === "literals") {
        return `        if (element is JsonPrimitive && element.isString) {\n            return ${d.name}.${v.kt}(element.content)\n        }`;
      }
      if (v.type.kind === "int") {
        return `        if (element is JsonPrimitive && !element.isString) {\n            element.content.toLongOrNull()?.let { return ${d.name}.${v.kt}(it) }\n        }`;
      }
      if (v.type.kind === "float") {
        return `        if (element is JsonPrimitive && !element.isString) {\n            element.content.toDoubleOrNull()?.let { return ${d.name}.${v.kt}(it) }\n        }`;
      }
      if (v.type.kind === "bool") {
        return `        if (element is JsonPrimitive && !element.isString) {\n            element.content.toBooleanStrictOrNull()?.let { return ${d.name}.${v.kt}(it) }\n        }`;
      }
      if (v.type.kind === "json") {
        return `        return ${d.name}.${v.kt}(element)`;
      }
      return `        try {\n            return ${d.name}.${v.kt}(jsonDecoder.json.decodeFromJsonElement<${ktType(v.type)}>(element))\n        } catch (_: SerializationException) {\n        }`;
    });
    const encodeCases = variants.map((v) => {
      if (v.fields) {
        return `            is ${d.name}.${v.kt} -> jsonEncoder.encodeJsonElement(\n                jsonEncoder.json.encodeToJsonElement(${d.name}.${v.kt}.serializer(), value),\n            )`;
      }
      if (v.type.kind === "json") {
        return `            is ${d.name}.${v.kt} -> jsonEncoder.encodeJsonElement(value.value)`;
      }
      return `            is ${d.name}.${v.kt} -> jsonEncoder.encodeJsonElement(\n                jsonEncoder.json.encodeToJsonElement<${ktType(v.type)}>(value.value),\n            )`;
    });
    return `${kotlinKDoc(d.docs)}@Immutable
@Serializable(with = ${serializerName}::class)
sealed interface ${d.name} {
${subtypes.join("\n\n")}
}

object ${serializerName} : KSerializer<${d.name}> {
    override val descriptor: SerialDescriptor =
        buildClassSerialDescriptor(${JSON.stringify(`${pkg}.${d.name}`)})

    override fun deserialize(decoder: Decoder): ${d.name} {
        val jsonDecoder = decoder.asJsonDecoder()
        val element = jsonDecoder.decodeJsonElement()
${decodeAttempts.join("\n")}
        throw SerializationException(${JSON.stringify(`${d.name} matches no variant`)})
    }

    override fun serialize(encoder: Encoder, value: ${d.name}) {
        val jsonEncoder = encoder.asJsonEncoder()
        when (value) {
${encodeCases.join("\n")}
        }
    }
}`;
  };

  const declare = (d) =>
    d.kind === "struct"
      ? structDecl(d.name, d.docs, d.fields, d.name)
      : d.kind === "strings"
        ? stringsDecl(d)
        : d.kind === "tagged"
          ? taggedDecl(d)
          : d.kind === "wrapped"
            ? wrappedDecl(d)
            : untaggedDecl(d);

  const callNames = calls.map((call) => upperFirst(call.method));
  unique(callNames, "PhoneCall");
  const callShadowed = new Set(callNames);
  const callTable = `/** A call the phone makes: the core's method, what it takes and what it answers. */
@Immutable
interface PhoneCallable<Params, Answer> {
    val method: String
    val paramsSerializer: KSerializer<Params>
    val answerSerializer: KSerializer<Answer>
}

/** The core's calls the phone makes, as mobile/wire.json names them. */
object PhoneCall {
${calls
  .map((call, index) => {
    const pType = ktType(call.takes, callShadowed);
    const aType = ktType(call.gives, callShadowed);
    return `    object ${callNames[index]} : PhoneCallable<${pType}, ${aType}> {
        override val method: String = ${JSON.stringify(call.method)}
        override val paramsSerializer: KSerializer<${pType}> = serializer()
        override val answerSerializer: KSerializer<${aType}> = serializer()
    }`;
  })
  .join("\n\n")}
}`;

  const number = (name) =>
    ctx
      .constant(`${WIRE}/protocol.rs`, name)
      .split("*")
      .reduce(
        (total, part) => total * Number(part.trim().replaceAll("_", "")),
        1,
      );
  const extensionless = [
    ...(await ctx.extensionlessNames()).matchAll(/"[^"]*"/g),
  ].map(([name]) => name);

  const body = declarations.map(declare).join("\n\n");

  return `// ${BANNER}

package ${pkg}

import androidx.compose.runtime.Immutable
import kotlinx.serialization.KSerializer
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException
import kotlinx.serialization.descriptors.PrimitiveKind
import kotlinx.serialization.descriptors.PrimitiveSerialDescriptor
import kotlinx.serialization.descriptors.SerialDescriptor
import kotlinx.serialization.descriptors.buildClassSerialDescriptor
import kotlinx.serialization.encoding.Decoder
import kotlinx.serialization.encoding.Encoder
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonDecoder
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonEncoder
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.decodeFromJsonElement
import kotlinx.serialization.json.encodeToJsonElement
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.serializer

/** Shared JSON codec for the core's wire payloads: ignores fields added by newer cores. */
val WireJson: Json = Json {
    ignoreUnknownKeys = true
    coerceInputValues = true
}

/** The core's protocol as this build speaks it, so a core that no longer serves this version turns it away at hello. */
object WireProtocol {
    const val NAME: String = ${ctx.constant(`${WIRE}/protocol.rs`, "PROTOCOL")}
    const val VERSION: Int = ${number("PROTOCOL_VERSION")}
    /** The largest payload the core sends in one frame. */
    const val MAX_FRAME_BYTES: Long = ${number("MAX_FRAME_BYTES")}L
}

/** Limits the core enforces on what the phone sends, so the phone checks them first. */
object LIMITS {
${ctx.limitValues.map(([name, value]) => `    const val ${name}: Long = ${value}L`).join("\n")}
}

/** How long the host waits on the phone, in seconds, so the phone waits as long. */
object WAITS {
${ctx.waitValues.map(([name, value]) => `    const val ${name}: Long = ${value}L`).join("\n")}
}

/** Addresses the phone writes into what it sends, as the core reads them. */
object URIS {
${(await ctx.uriValues()).map(([name, value]) => `    const val ${name}: String = ${value}`).join("\n")}
}

/** The bare names a project spells out in full, which are files without an extension. */
val EXTENSIONLESS: List<String> = listOf(${extensionless.join(", ")})

private fun Decoder.asJsonDecoder(): JsonDecoder =
    this as? JsonDecoder
        ?: throw SerializationException("Wire types require kotlinx.serialization.json.Json")

private fun Encoder.asJsonEncoder(): JsonEncoder =
    this as? JsonEncoder
        ?: throw SerializationException("Wire types require kotlinx.serialization.json.Json")

/** What a call that answers nothing answers: JSON's null. */
@Immutable
@Serializable(with = WireNullSerializer::class)
data object WireNull

object WireNullSerializer : KSerializer<WireNull> {
    override val descriptor: SerialDescriptor =
        PrimitiveSerialDescriptor("${pkg}.WireNull", PrimitiveKind.STRING)

    override fun deserialize(decoder: Decoder): WireNull {
        decoder.asJsonDecoder().decodeJsonElement()
        return WireNull
    }

    override fun serialize(encoder: Encoder, value: WireNull) {
        encoder.asJsonEncoder().encodeJsonElement(JsonNull)
    }
}

/** A Rust pair, which JSON holds as an array of two. */
@Immutable
@Serializable(with = WirePairSerializer::class)
data class WirePair<First, Second>(
    val first: First,
    val second: Second,
)

class WirePairSerializer<First, Second>(
    private val firstSerializer: KSerializer<First>,
    private val secondSerializer: KSerializer<Second>,
) : KSerializer<WirePair<First, Second>> {
    override val descriptor: SerialDescriptor =
        buildClassSerialDescriptor("${pkg}.WirePair") {
            element("first", firstSerializer.descriptor)
            element("second", secondSerializer.descriptor)
        }

    override fun deserialize(decoder: Decoder): WirePair<First, Second> {
        val jsonDecoder = decoder.asJsonDecoder()
        val array = jsonDecoder.decodeJsonElement().jsonArray
        if (array.size < 2) {
            throw SerializationException("WirePair expects 2 elements, got \${array.size}")
        }
        return WirePair(
            first = jsonDecoder.json.decodeFromJsonElement(firstSerializer, array[0]),
            second = jsonDecoder.json.decodeFromJsonElement(secondSerializer, array[1]),
        )
    }

    override fun serialize(encoder: Encoder, value: WirePair<First, Second>) {
        val jsonEncoder = encoder.asJsonEncoder()
        val array = buildJsonArray {
            add(jsonEncoder.json.encodeToJsonElement(firstSerializer, value.first))
            add(jsonEncoder.json.encodeToJsonElement(secondSerializer, value.second))
        }
        jsonEncoder.encodeJsonElement(array)
    }
}

${callTable}

${body}
`;
}
