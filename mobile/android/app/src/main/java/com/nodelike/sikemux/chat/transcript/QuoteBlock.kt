package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.MdElement
import com.nodelike.sikemux.core.MdNode
import com.nodelike.sikemux.core.WhyChip
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import kotlinx.coroutines.delay

private const val QUOTE_COPIED_RESET_MS = 1_800L
private val QUOTE_COPY_SHAPE = RoundedCornerShape(7.dp)
private val SUPERSCRIPT_DIGITS = charArrayOf('⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹')
private val STRIPPED_SCHEMES = listOf("https://", "http://", "mailto:")

@Composable
internal fun QuoteBlock(
    quote: MdElement.Quote,
    style: ProseStyle,
    crew: TranscriptCrew,
    whyChips: List<WhyChip>,
    marks: FindMarks?,
    depth: Int,
    inQuote: Boolean,
    callbacks: MarkdownCallbacks,
) {
    val palette = SikemuxTheme.palette
    val context = LocalContext.current
    val quoted = remember(style) { style.copy(italic = true) }
    val plain = remember(quote.c, inQuote) { if (inQuote) "" else plainQuoteText(quote.c) }
    var copied by remember(quote) { mutableStateOf(false) }
    LaunchedEffect(copied) {
        if (copied) {
            delay(QUOTE_COPIED_RESET_MS)
            copied = false
        }
    }
    val barModifier =
        Modifier
            .drawBehind { drawRect(color = palette.accent, size = Size(2.dp.toPx(), size.height)) }
            .padding(start = 16.dp)
    if (!inQuote && plain.isNotEmpty()) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.Top,
            modifier = Modifier.fillMaxWidth(),
        ) {
            Box(modifier = Modifier.weight(1f).then(barModifier)) {
                MdNodeContents(
                    nodes = quote.c,
                    style = quoted,
                    crew = crew,
                    whyChips = whyChips,
                    marks = marks,
                    separated = true,
                    depth = depth,
                    inQuote = true,
                    callbacks = callbacks,
                )
            }
            Box(
                contentAlignment = Alignment.Center,
                modifier =
                    Modifier
                        .size(26.dp)
                        .clip(QUOTE_COPY_SHAPE)
                        .clickable(role = Role.Button) {
                            copyToClipboard(context, plain, label = "Quote")
                            Haptics.copy()
                            copied = true
                        }
                        .semantics { contentDescription = if (copied) "Copied" else "Copy quote" },
            ) {
                BrandMark(
                    vector = if (copied) PhoneIcons.Check else PhoneIcons.Copy,
                    size = 13.dp,
                    tint = if (copied) palette.ink else palette.inkFaint,
                )
            }
        }
    } else {
        Box(modifier = Modifier.fillMaxWidth().then(barModifier)) {
            MdNodeContents(
                nodes = quote.c,
                style = quoted,
                crew = crew,
                whyChips = whyChips,
                marks = marks,
                separated = true,
                depth = depth,
                inQuote = true,
                callbacks = callbacks,
            )
        }
    }
}

private fun isZeroWidth(ch: Char): Boolean = ch == '\u200B' || ch == '\u200C' || ch == '\u200D' || ch == '\uFEFF'

internal fun hasVisibleContent(nodes: List<MdNode>): Boolean = nodes.any(::nodeHasVisibleContent)

private fun nodeHasVisibleContent(node: MdNode): Boolean =
    when (node) {
        is MdNode.Text -> node.value.any { !it.isWhitespace() && !isZeroWidth(it) }
        is MdNode.Element ->
            when (val el = node.value) {
                is MdElement.Code -> el.v.isNotBlank()
                is MdElement.Pre -> el.v.isNotBlank()
                MdElement.Br -> false
                MdElement.Hr,
                is MdElement.Table,
                is MdElement.Details,
                is MdElement.Img,
                is MdElement.Fnref,
                -> true
                else -> hasVisibleContent(el.childrenOrNull().orEmpty())
            }
    }

internal fun plainQuoteText(nodes: List<MdNode>): String = plainNodes(nodes, between = "\n\n")

private fun plainNodes(
    nodes: List<MdNode>,
    between: String,
): String {
    val blocks = ArrayList<String>()
    val inline = StringBuilder()

    fun flushInline() {
        val trimmed = inline.toString().trim()
        inline.clear()
        if (trimmed.isNotEmpty()) blocks.add(trimmed)
    }
    for (node in nodes) {
        if (!isBlockNode(node)) {
            inline.append(plainInline(node))
            continue
        }
        flushInline()
        if (node is MdNode.Element) {
            val block = plainBlock(node.value)
            if (block.isNotEmpty()) blocks.add(block)
        }
    }
    flushInline()
    return blocks.joinToString(between)
}

private fun plainBlock(element: MdElement): String =
    when (element) {
        is MdElement.Ul -> plainList(element.c, start = null)
        is MdElement.Ol -> plainList(element.c, start = (element.start ?: 1L).toInt())
        is MdElement.Pre -> element.v.trimEnd('\n')
        is MdElement.Table -> tableToMarkdown(element)
        MdElement.Hr -> ""
        is MdElement.Img -> element.alt
        else -> plainNodes(element.childrenOrNull().orEmpty(), between = "\n\n")
    }

private fun plainList(
    items: List<MdNode>,
    start: Int?,
): String {
    val lines = ArrayList<String>()
    var visibleIndex = 0
    for (node in items) {
        val li = (node as? MdNode.Element)?.value as? MdElement.Li
        if (li != null && hasVisibleContent(li.c)) {
            val marker = if (start != null) "${start + visibleIndex}. " else "- "
            visibleIndex += 1
            val indent = " ".repeat(marker.length)
            val body = plainNodes(li.c, between = "\n")
            val bodyLines = body.split('\n')
            val first = marker + bodyLines.firstOrNull().orEmpty()
            val formatted =
                buildList(bodyLines.size) {
                    add(first)
                    for (i in 1 until bodyLines.size) {
                        val line = bodyLines[i]
                        add(if (line.isEmpty()) "" else "$indent$line")
                    }
                }
            lines.add(formatted.joinToString("\n"))
        }
    }
    return lines.joinToString("\n")
}

private fun plainInline(node: MdNode): String =
    when (node) {
        is MdNode.Text -> node.value
        is MdNode.Element ->
            when (val el = node.value) {
                is MdElement.Code -> el.v
                MdElement.Br -> "\n"
                is MdElement.Fnref -> superscriptDigits(el.n)
                is MdElement.Img -> el.alt
                is MdElement.A -> {
                    val words = el.c.joinToString("", transform = ::plainInline)
                    val trimmed = words.trim()
                    val bare = STRIPPED_SCHEMES.fold(el.href) { href, scheme -> href.removePrefix(scheme) }
                    when {
                        trimmed.isEmpty() || trimmed == el.href || trimmed == bare -> el.href
                        else -> "$words (${el.href})"
                    }
                }
                else -> el.childrenOrNull().orEmpty().joinToString("", transform = ::plainInline)
            }
    }

private fun superscriptDigits(number: Long): String =
    buildString {
        for (ch in number.toString()) {
            val idx = ch - '0'
            if (idx in SUPERSCRIPT_DIGITS.indices) append(SUPERSCRIPT_DIGITS[idx])
        }
    }
