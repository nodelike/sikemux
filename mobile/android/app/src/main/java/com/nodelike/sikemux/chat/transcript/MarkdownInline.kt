package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.text.InlineTextContent
import androidx.compose.foundation.text.appendInlineContent
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.Placeholder
import androidx.compose.ui.text.PlaceholderVerticalAlign
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.BaselineShift
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.core.MdElement
import com.nodelike.sikemux.core.MdNode
import com.nodelike.sikemux.core.WhyChip
import com.nodelike.sikemux.core.WhyOpen
import com.nodelike.sikemux.design.AgentInlinePill
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.InlinePill
import com.nodelike.sikemux.design.JetBrainsMonoFamily
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxPalette
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.mixedWith
import com.nodelike.sikemux.haptics.Haptics

@Composable
fun RichProseText(
    nodes: List<MdNode>,
    style: ProseStyle,
    crew: TranscriptCrew,
    whyChips: List<WhyChip>,
    marks: FindMarks?,
    callbacks: MarkdownCallbacks,
    fontWeight: FontWeight = FontWeight.Normal,
    letterSpacingSp: Float = 0f,
    textAlign: TextAlign = TextAlign.Start,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val built =
        remember(nodes, style, crew, whyChips, marks, palette) {
            InlineMarkdownBuilder(crew, whyChips, marks, palette, callbacks).build(nodes)
        }
    val textStyle =
        remember(typography.body.fontFamily, fontWeight, style, letterSpacingSp) {
            TextStyle(
                fontFamily = typography.body.fontFamily,
                fontWeight = fontWeight,
                fontStyle = if (style.italic) FontStyle.Italic else FontStyle.Normal,
                fontSize = style.sizeSp.sp,
                lineHeight = style.lineHeightSp.sp,
                letterSpacing = letterSpacingSp.sp,
                color = style.color,
            )
        }
    Text(
        text = built.annotated,
        inlineContent = built.inlines,
        style = textStyle,
        textAlign = textAlign,
        modifier = modifier.fillMaxWidth(),
    )
}

internal data class BuiltInline(
    val annotated: AnnotatedString,
    val inlines: Map<String, InlineTextContent>,
)

private class InlineMarkdownBuilder(
    private val crew: TranscriptCrew,
    private val whyChips: List<WhyChip>,
    private val marks: FindMarks?,
    private val palette: SikemuxPalette,
    private val callbacks: MarkdownCallbacks,
) {
    private val inlines = LinkedHashMap<String, InlineTextContent>()
    private val cursor = marks?.let { FindCursor(it.base) }
    private var inlineSeq = 0

    fun build(nodes: List<MdNode>): BuiltInline {
        val annotated = buildAnnotatedString { appendNodes(nodes, allowPaths = true) }
        return BuiltInline(annotated, inlines)
    }

    private fun registerInline(
        widthSp: Float,
        heightSp: Float,
        content: @Composable () -> Unit,
    ): String {
        val id = "inl_${inlineSeq++}"
        inlines[id] =
            InlineTextContent(
                placeholder = Placeholder(widthSp.sp, heightSp.sp, PlaceholderVerticalAlign.TextCenter),
            ) { content() }
        return id
    }

    private fun AnnotatedString.Builder.appendPlain(
        text: String,
        counts: Boolean = true,
    ) {
        val baseStart = length
        append(text)
        val activeMarks = marks
        val activeCursor = cursor
        if (!counts || activeMarks == null || activeCursor == null) return
        val start = activeCursor.at
        activeCursor.at += text.length
        for (range in activeMarks.ranges) {
            val lo = maxOf(range.start - start, 0)
            val hi = minOf(range.end - start, text.length)
            if (hi > lo) {
                val isCurrent = activeMarks.currentStart == range.start
                addStyle(
                    SpanStyle(
                        background = if (isCurrent) palette.accent else palette.accent.copy(alpha = 0.34f),
                        color = if (isCurrent) palette.sunken else palette.ink,
                    ),
                    baseStart + lo,
                    baseStart + hi,
                )
            }
        }
    }

    private fun AnnotatedString.Builder.appendNamed(text: String) {
        if ('@' !in text || crew.named.isEmpty()) {
            appendPlain(text)
            return
        }
        for (part in crew.split(text)) {
            val agent = part.agent
            if (agent != null) {
                cursor?.let { it.at += part.words.length }
                val width = (agent.written.length * 7.6f + 28f).coerceIn(54f, 220f)
                val id =
                    registerInline(width, 21f) {
                        AgentInlinePill(
                            agentName = agent.written,
                            onClick = {
                                Haptics.tabSwitch()
                                callbacks.onOpenAgent(agent.id)
                            },
                            mark = {
                                val icon =
                                    if (agent.chief) {
                                        PhoneIcons.Brand
                                    } else {
                                        PhoneIcons.agentMark(agent.provider) ?: PhoneIcons.Agent
                                    }
                                val tint =
                                    when {
                                        agent.chief -> palette.accent
                                        PhoneIcons.isMulticolor(agent.provider) -> null
                                        else -> palette.secondary
                                    }
                                BrandMark(vector = icon, size = 13.dp, tint = tint)
                            },
                        )
                    }
                appendInlineContent(id, agent.written)
            } else {
                appendPlain(part.words)
            }
        }
    }

    private fun AnnotatedString.Builder.appendCodeChip(value: String) {
        val start = length
        appendPlain(value)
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

    private fun AnnotatedString.Builder.appendWebLink(
        url: String,
        content: () -> Unit,
    ) {
        val linkInk = palette.accent.mixedWith(palette.ink, 0.5f)
        HostFileRules.serviceMarkIcon(url)?.let { iconName ->
            PhoneIcons.named(iconName)?.let { vector ->
                val id = registerInline(16f, 15f) { BrandMark(vector = vector, size = 12.dp, tint = linkInk) }
                appendInlineContent(id, "")
            }
        }
        pushLink(
            LinkAnnotation.Clickable(
                tag = url,
                styles = TextLinkStyles(SpanStyle(color = linkInk, textDecoration = TextDecoration.Underline)),
            ) { callbacks.onOpenUrl(url) },
        )
        content()
        pop()
    }

    private fun AnnotatedString.Builder.appendHostImageLink(
        imagePath: String,
        content: () -> Unit,
    ) {
        pushLink(
            LinkAnnotation.Clickable(
                tag = imagePath,
                styles = TextLinkStyles(SpanStyle(color = palette.accent)),
            ) { callbacks.onOpenHostImage(imagePath) },
        )
        content()
        pop()
    }

    private fun AnnotatedString.Builder.appendNodes(
        list: List<MdNode>,
        allowPaths: Boolean,
    ) {
        for (node in list) {
            when (node) {
                is MdNode.Text -> appendNamed(node.value)
                is MdNode.Element -> appendElement(node.value, allowPaths)
            }
        }
    }

    private fun AnnotatedString.Builder.appendElement(
        el: MdElement,
        allowPaths: Boolean,
    ) {
        when (el) {
            is MdElement.Code -> appendCode(el)
            is MdElement.Strong ->
                withSpan(SpanStyle(fontWeight = FontWeight.SemiBold, color = palette.ink)) {
                    appendNodes(el.c, allowPaths)
                }
            is MdElement.Em -> withSpan(SpanStyle(fontStyle = FontStyle.Italic)) { appendNodes(el.c, allowPaths) }
            is MdElement.Del ->
                withSpan(SpanStyle(textDecoration = TextDecoration.LineThrough, color = palette.tertiary)) {
                    appendNodes(el.c, allowPaths)
                }
            is MdElement.Faint -> withSpan(SpanStyle(color = palette.tertiary)) { appendNodes(el.c, allowPaths) }
            MdElement.Br -> appendPlain("\n")
            is MdElement.Fnref ->
                withSpan(
                    SpanStyle(fontSize = 10.sp, baselineShift = BaselineShift.Superscript, color = palette.accent),
                ) { appendPlain(el.n.toString(), counts = false) }
            is MdElement.Path -> appendPath(el, allowPaths)
            is MdElement.Img -> appendImage(el, allowPaths)
            is MdElement.A -> appendAnchor(el, allowPaths)
            else -> el.childrenOrNull()?.let { appendNodes(it, allowPaths) }
        }
    }

    private fun AnnotatedString.Builder.withSpan(
        span: SpanStyle,
        block: () -> Unit,
    ) {
        pushStyle(span)
        block()
        pop()
    }

    private fun AnnotatedString.Builder.appendCode(el: MdElement.Code) {
        if (el.v.startsWith("@")) {
            val splits = crew.split(el.v)
            if (splits.size == 1 && splits[0].agent != null) {
                appendNamed(el.v)
                return
            }
        }
        appendCodeChip(el.v)
    }

    private fun AnnotatedString.Builder.appendPath(
        el: MdElement.Path,
        allowPaths: Boolean,
    ) {
        val imagePath = if (allowPaths) HostFileRules.imagePath(el.href) else null
        if (allowPaths && HostFileRules.namesFile(el.href)) {
            val iconId =
                registerInline(15f, 14f) {
                    BrandMark(vector = PhoneIcons.File, size = 12.dp, tint = palette.inkDim)
                }
            appendInlineContent(iconId, "")
        }
        val plainCode = { FindText.words(MdElement.P(el.c), false) }
        if (imagePath != null) {
            appendHostImageLink(imagePath) {
                if (el.code == true) appendCodeChip(plainCode()) else appendNodes(el.c, false)
            }
        } else if (el.code == true) {
            appendCodeChip(plainCode())
        } else {
            appendNodes(el.c, false)
        }
    }

    private fun AnnotatedString.Builder.appendImage(
        el: MdElement.Img,
        allowPaths: Boolean,
    ) {
        val label = el.alt.ifEmpty { el.src }
        val web = HostFileRules.openableUrl(el.src)
        val imgPath = if (allowPaths) HostFileRules.imagePath(el.src) else null
        when {
            web != null -> appendWebLink(web) { appendPlain(label, counts = false) }
            imgPath != null -> appendHostImageLink(imgPath) { appendPlain(label, counts = false) }
            else -> appendPlain(el.alt, counts = false)
        }
    }

    private fun AnnotatedString.Builder.appendAnchor(
        el: MdElement.A,
        allowPaths: Boolean,
    ) {
        if (el.href.startsWith(WhyLink.PREFIX)) {
            appendWhyChip(el)
            return
        }
        val web = HostFileRules.openableUrl(el.href)
        val imgPath = if (el.file == true && allowPaths) HostFileRules.imagePath(el.href) else null
        when {
            web != null -> appendWebLink(web) { appendNodes(el.c, false) }
            imgPath != null -> {
                val iconId =
                    registerInline(15f, 14f) {
                        BrandMark(vector = PhoneIcons.File, size = 12.dp, tint = palette.inkDim)
                    }
                appendInlineContent(iconId, "")
                appendHostImageLink(imgPath) { appendNodes(el.c, false) }
            }
            else -> appendNodes(el.c, false)
        }
    }

    private fun AnnotatedString.Builder.appendWhyChip(el: MdElement.A) {
        cursor?.let { it.at += FindText.words(MdElement.P(el.c), false).length }
        val chip = whyChips.firstOrNull { it.href == el.href } ?: return
        val words = WhyLink.words(chip)
        val totalChars = words.key.length + (if (words.title.isNotEmpty()) words.title.length + 1 else 0)
        val width = (totalChars * 7.2f + 32f).coerceIn(72f, 250f)
        val chatTarget = (chip.open as? WhyOpen.Chat)?.agent
        val id =
            registerInline(width, 21f) {
                InlinePill(
                    label = words.key,
                    title = words.title.takeIf { it.isNotEmpty() },
                    textSizeSp = 12.5f,
                    onClick = chatTarget?.let { agent -> { callbacks.onOpenAgent(agent) } },
                    mark = {
                        PhoneIcons.named(words.iconName)?.let { vec ->
                            BrandMark(vector = vec, size = 12.dp, tint = palette.tertiary)
                        }
                    },
                )
            }
        appendInlineContent(id, words.key)
    }
}
