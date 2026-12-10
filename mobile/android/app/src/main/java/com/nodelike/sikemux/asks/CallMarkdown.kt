package com.nodelike.sikemux.asks

import androidx.compose.foundation.text.InlineTextContent
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.core.AgentFace
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.design.AgentBuddyMark
import com.nodelike.sikemux.design.AgentInlinePill
import com.nodelike.sikemux.design.BuddyFace
import com.nodelike.sikemux.design.InlinePillSizer
import com.nodelike.sikemux.design.JetBrainsMonoFamily
import com.nodelike.sikemux.design.SikemuxPalette
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.appendInline
import com.nodelike.sikemux.design.currentInlinePillSizer
import com.nodelike.sikemux.design.mixedWith
import com.nodelike.sikemux.haptics.Haptics

@Immutable
data class AskAgent(
    val id: String,
    val written: String,
    val chief: Boolean,
    val provider: String,
    val face: AgentFace? = null,
)

@Immutable
data class AskCrew(
    val named: List<AskAgent>,
) {
    fun split(text: String): List<Pair<String, AskAgent?>> {
        if ('@' !in text || named.isEmpty()) return listOf(text to null)
        val out = ArrayList<Pair<String, AskAgent?>>()
        val plain = StringBuilder()
        var pos = 0
        while (pos < text.length) {
            val at = text.indexOf('@', pos)
            if (at < 0) {
                plain.append(text, pos, text.length)
                break
            }
            plain.append(text, pos, at)
            val found = matchAt(text, at)
            if (found != null) {
                if (plain.isNotEmpty()) {
                    out.add(plain.toString() to null)
                    plain.setLength(0)
                }
                out.add(found.written to found)
                pos = at + found.written.length
            } else {
                plain.append('@')
                pos = at + 1
            }
        }
        if (plain.isNotEmpty()) out.add(plain.toString() to null)
        return out
    }

    private fun matchAt(
        text: String,
        at: Int,
    ): AskAgent? =
        named.firstOrNull { agent ->
            if (!text.regionMatches(at, agent.written, 0, agent.written.length)) return@firstOrNull false
            val after = at + agent.written.length
            after >= text.length || !isHandleChar(text[after])
        }

    private fun isHandleChar(ch: Char): Boolean = ch.isLetterOrDigit() || ch == '_' || ch == '-'

    companion object {
        val Empty = AskCrew(emptyList())

        fun fromView(view: DeviceView?): AskCrew {
            if (view == null) return Empty
            val seen = HashSet<String>()
            val workspaceFaces = view.workspace.agents.orEmpty().associate { it.id to it.face }
            val agents =
                view.inbox.agents.mapNotNull { agent ->
                    val raw = if (agent.chief == true) "Chief" else agent.name
                    val handle = raw?.trim()?.takeIf { it.isNotEmpty() }?.let { "@${it.trimStart('@')}" }
                    if (handle == null || !seen.add(handle)) return@mapNotNull null
                    AskAgent(
                        id = agent.agentId,
                        written = handle,
                        chief = agent.chief == true,
                        provider = agent.cli,
                        face = agent.face ?: workspaceFaces[agent.agentId],
                    )
                }.sortedByDescending { it.written.length }
            return AskCrew(agents)
        }
    }
}

internal sealed interface CallMdSpan {
    data class Text(val value: String) : CallMdSpan

    data class Code(val value: String) : CallMdSpan

    data class Strong(val children: List<CallMdSpan>) : CallMdSpan

    data class Em(val children: List<CallMdSpan>) : CallMdSpan

    data class Del(val children: List<CallMdSpan>) : CallMdSpan

    data class Link(val label: List<CallMdSpan>, val url: String) : CallMdSpan
}

@Composable
fun CallMarkdownText(
    raw: String,
    strong: Color,
    style: TextStyle,
    color: Color,
    crew: AskCrew = AskCrew.Empty,
    onOpenUrl: (String) -> Unit = {},
    onOpenAgent: (String) -> Unit = {},
    modifier: Modifier = Modifier,
    maxLines: Int = Int.MAX_VALUE,
    overflow: TextOverflow = TextOverflow.Clip,
) {
    val palette = SikemuxTheme.palette
    val pillSizer = currentInlinePillSizer()
    val built =
        remember(raw, strong, palette, crew, onOpenUrl, onOpenAgent, pillSizer) {
            CallMdBuilder(strong, palette, crew, onOpenUrl, onOpenAgent, pillSizer).build(parseCallMarkdown(raw))
        }
    Text(
        text = built.first,
        inlineContent = built.second,
        style = style,
        color = color,
        maxLines = maxLines,
        overflow = overflow,
        modifier = modifier,
    )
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
    url.startsWith("https://") || url.startsWith("http://") || url.startsWith("mailto:")

internal class CallMdBuilder(
    private val strong: Color,
    private val palette: SikemuxPalette,
    private val crew: AskCrew,
    private val onOpenUrl: (String) -> Unit,
    private val onOpenAgent: (String) -> Unit,
    private val pillSizer: InlinePillSizer = InlinePillSizer.Fallback,
) {
    private val inlines = LinkedHashMap<String, InlineTextContent>()
    private var seq = 0

    fun build(spans: List<CallMdSpan>): Pair<AnnotatedString, Map<String, InlineTextContent>> {
        val annotated = buildAnnotatedString { appendSpans(spans) }
        return annotated to inlines
    }

    private fun AnnotatedString.Builder.appendSpans(spans: List<CallMdSpan>) {
        for (span in spans) {
            when (span) {
                is CallMdSpan.Text -> appendNamed(span.value)
                is CallMdSpan.Code -> appendCode(span.value)
                is CallMdSpan.Strong -> {
                    pushStyle(SpanStyle(fontWeight = FontWeight.SemiBold, color = strong))
                    appendSpans(span.children)
                    pop()
                }
                is CallMdSpan.Em -> {
                    pushStyle(SpanStyle(fontStyle = FontStyle.Italic))
                    appendSpans(span.children)
                    pop()
                }
                is CallMdSpan.Del -> {
                    pushStyle(SpanStyle(textDecoration = TextDecoration.LineThrough, color = palette.tertiary))
                    appendSpans(span.children)
                    pop()
                }
                is CallMdSpan.Link -> appendLink(span)
            }
        }
    }

    private fun AnnotatedString.Builder.appendCode(value: String) {
        if (value.startsWith("@")) {
            val parts = crew.split(value)
            if (parts.size == 1 && parts[0].second != null) {
                appendNamed(value)
                return
            }
        }
        val start = length
        append(value)
        addStyle(
            SpanStyle(
                fontFamily = JetBrainsMonoFamily,
                fontSize = 12.5.sp,
                color = palette.accent,
                background = palette.accentSoft,
            ),
            start,
            length,
        )
    }

    private fun AnnotatedString.Builder.appendLink(link: CallMdSpan.Link) {
        val linkInk = palette.accent.mixedWith(palette.ink, 0.5f)
        pushLink(
            LinkAnnotation.Clickable(
                tag = link.url,
                styles = TextLinkStyles(SpanStyle(color = linkInk, textDecoration = TextDecoration.Underline)),
            ) { onOpenUrl(link.url) },
        )
        appendSpans(link.label)
        pop()
    }

    private fun AnnotatedString.Builder.appendNamed(text: String) {
        if ('@' !in text || crew.named.isEmpty()) {
            append(text)
            return
        }
        for ((words, agent) in crew.split(text)) {
            if (agent != null) {
                val id = "ask_inl_${seq++}"
                inlines[id] =
                    InlineTextContent(pillSizer.agentPlaceholder(agent.written)) {
                        AgentInlinePill(
                            agentName = agent.written,
                            onClick = {
                                Haptics.tabSwitch()
                                onOpenAgent(agent.id)
                            },
                            mark = { AskAgentMark(agent) },
                        )
                    }
                appendInline(id, agent.written)
            } else {
                append(words)
            }
        }
    }
}

@Composable
private fun AskAgentMark(agent: AskAgent) {
    val buddy = agent.face?.let { BuddyFace(it.pack, it.shape, it.color.toInt(), it.box) }
    AgentBuddyMark(
        provider = agent.provider,
        face = buddy,
        chief = agent.chief,
        size = 13.dp,
    )
}

private val BULLET_PREFIX = Regex("^\\s*[-*+]\\s+")
private val HEADING_PREFIX = Regex("^#{1,6}\\s+")
