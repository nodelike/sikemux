package com.nodelike.sikemux.asks

import com.nodelike.sikemux.chat.transcript.ArtifactLink

internal sealed interface CallMdSpan {
    data class Text(val value: String) : CallMdSpan

    data class Code(val value: String) : CallMdSpan

    data class Strong(val children: List<CallMdSpan>) : CallMdSpan

    data class Em(val children: List<CallMdSpan>) : CallMdSpan

    data class Del(val children: List<CallMdSpan>) : CallMdSpan

    data class Link(val label: List<CallMdSpan>, val url: String) : CallMdSpan
}

internal fun stripCallMarkdown(raw: String): String {
    val first = raw.lineSequence().map { it.trim() }.firstOrNull { it.isNotEmpty() && !it.startsWith("```") }.orEmpty()
    val cleaned = first.replace(HEADING_PREFIX, "")
    return flattenSpans(parseCallMarkdown(cleaned))
}

private fun flattenSpans(spans: List<CallMdSpan>): String =
    buildString {
        for (span in spans) {
            when (span) {
                is CallMdSpan.Text -> append(span.value)
                is CallMdSpan.Code -> append(span.value)
                is CallMdSpan.Strong -> append(flattenSpans(span.children))
                is CallMdSpan.Em -> append(flattenSpans(span.children))
                is CallMdSpan.Del -> append(flattenSpans(span.children))
                is CallMdSpan.Link -> append(flattenSpans(span.label))
            }
        }
    }

internal fun parseCallMarkdown(raw: String): List<CallMdSpan> {
    val listed = BULLET_PREFIX.find(raw)
    val source = if (listed != null) "• " + raw.substring(listed.range.last + 1) else raw
    return parseInline(source)
}

private fun parseInline(text: String): List<CallMdSpan> {
    val out = ArrayList<CallMdSpan>()
    val plain = StringBuilder()
    var i = 0
    while (i < text.length) {
        val parsed = nextToken(text, i)
        if (parsed != null) {
            if (plain.isNotEmpty()) {
                out.add(CallMdSpan.Text(plain.toString()))
                plain.setLength(0)
            }
            out.add(parsed.first)
            i = parsed.second
        } else {
            plain.append(text[i])
            i += 1
        }
    }
    if (plain.isNotEmpty()) out.add(CallMdSpan.Text(plain.toString()))
    return out
}

private fun nextToken(
    text: String,
    at: Int,
): Pair<CallMdSpan, Int>? =
    when (text[at]) {
        '`' -> parseCode(text, at)
        '[' -> parseLink(text, at)
        '*' -> parseStar(text, at)
        '~' -> parseDel(text, at)
        else -> null
    }

private fun parseCode(
    text: String,
    at: Int,
): Pair<CallMdSpan, Int>? {
    val end = text.indexOf('`', at + 1)
    if (end <= at + 1) return null
    return CallMdSpan.Code(text.substring(at + 1, end)) to (end + 1)
}

private fun parseLink(
    text: String,
    at: Int,
): Pair<CallMdSpan, Int>? {
    val closeBracket = text.indexOf("](", at + 1)
    if (closeBracket <= at + 1) return null
    val closeParen = text.indexOf(')', closeBracket + 2)
    if (closeParen <= closeBracket + 2) return null
    val url = text.substring(closeBracket + 2, closeParen).trim()
    if (!isOpenableUrl(url)) return null
    val label = parseInline(text.substring(at + 1, closeBracket))
    return CallMdSpan.Link(label, url) to (closeParen + 1)
}

private fun parseStar(
    text: String,
    at: Int,
): Pair<CallMdSpan, Int>? {
    if (text.startsWith("**", at)) {
        val end = text.indexOf("**", at + 2)
        if (end > at + 2) {
            return CallMdSpan.Strong(parseInline(text.substring(at + 2, end))) to (end + 2)
        }
    }
    if (at + 1 < text.length && text[at + 1] != ' ' && text[at + 1] != '*') {
        val end = text.indexOf('*', at + 1)
        if (end > at + 1 && text[end - 1] != ' ') {
            return CallMdSpan.Em(parseInline(text.substring(at + 1, end))) to (end + 1)
        }
    }
    return null
}

private fun parseDel(
    text: String,
    at: Int,
): Pair<CallMdSpan, Int>? {
    if (!text.startsWith("~~", at)) return null
    val end = text.indexOf("~~", at + 2)
    if (end <= at + 2) return null
    return CallMdSpan.Del(parseInline(text.substring(at + 2, end))) to (end + 2)
}

private fun isOpenableUrl(url: String): Boolean =
    url.startsWith("https://") || url.startsWith("http://") || url.startsWith("mailto:") ||
        ArtifactLink.page(url) != null

private val BULLET_PREFIX = Regex("^\\s*[-*+]\\s+")
private val HEADING_PREFIX = Regex("^#{1,6}\\s+")
