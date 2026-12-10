package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.core.MdElement
import com.nodelike.sikemux.core.MdNode
import com.nodelike.sikemux.core.WhyChip
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.currentInlinePillSizer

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
    quietAsideFrom: Int = nodes.size,
    skipFindChars: Int = 0,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val pillSizer = currentInlinePillSizer()
    val built =
        remember(nodes, style, crew, whyChips, marks, palette, pillSizer, quietAsideFrom, skipFindChars) {
            InlineMarkdownBuilder(crew, whyChips, marks, palette, callbacks, pillSizer, style.sizeSp, skipFindChars)
                .build(nodes, quietAsideFrom)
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

private val headingScales = floatArrayOf(1.52f, 1.24f, 1.1f)
private val headingRoom = floatArrayOf(0.61f, 1.5f, 1.0f)

private data class HeadingSection(
    val number: Int,
    val nodes: List<MdNode>,
    val skippedChars: Int,
)

@Composable
internal fun HeadingBlock(
    heading: MdElement.H,
    style: ProseStyle,
    crew: TranscriptCrew,
    whyChips: List<WhyChip>,
    marks: FindMarks?,
    first: Boolean,
    callbacks: MarkdownCallbacks,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val level = heading.l.toInt().coerceIn(1, 6)
    val isAside = level == 3
    val scale = headingScales.getOrNull(level - 1) ?: 1f
    val sizeSp = style.sizeSp * scale
    val topPad = if (first) 0.dp else (style.sizeSp * (headingRoom.getOrNull(level - 1) ?: 0.4f)).dp
    val tracking =
        when (level) {
            1 -> (-0.33f).sp
            2 -> (-0.18f).sp
            3 -> (-0.1f).sp
            else -> 0.sp
        }
    val headingStyle =
        ProseStyle(
            sizeSp = sizeSp,
            lineHeightSp = sizeSp * if (isAside) 1.4f else 1.3f,
            color = if (level >= 5) palette.inkDim else palette.ink,
        )
    val section = remember(heading.c, isAside) { if (isAside) parseHeadingSection(heading.c) else null }
    val bodyNodes = section?.nodes ?: heading.c
    val quietAsideFrom = remember(bodyNodes, isAside) { if (isAside) trailingAsideStart(bodyNodes) else bodyNodes.size }
    val skipped = section?.skippedChars ?: 0
    if (section != null) {
        Row(
            verticalAlignment = Alignment.Top,
            modifier = Modifier.fillMaxWidth().padding(top = topPad),
        ) {
            Text(
                text = "%02d".format(section.number),
                style = typography.mono(12.5f).copy(lineHeight = headingStyle.lineHeightSp.sp),
                color = palette.accent,
                modifier = Modifier.width(22.dp),
            )
            RichProseText(
                nodes = bodyNodes,
                style = headingStyle,
                crew = crew,
                whyChips = whyChips,
                marks = marks,
                callbacks = callbacks,
                fontWeight = FontWeight.SemiBold,
                letterSpacingSp = tracking.value,
                quietAsideFrom = quietAsideFrom,
                skipFindChars = skipped,
                modifier = Modifier.weight(1f),
            )
        }
    } else {
        RichProseText(
            nodes = bodyNodes,
            style = headingStyle,
            crew = crew,
            whyChips = whyChips,
            marks = marks,
            callbacks = callbacks,
            fontWeight = FontWeight.SemiBold,
            letterSpacingSp = tracking.value,
            quietAsideFrom = quietAsideFrom,
            modifier = Modifier.padding(top = topPad),
        )
    }
}

private fun parseHeadingSection(nodes: List<MdNode>): HeadingSection? {
    val first = (nodes.firstOrNull() as? MdNode.Text)?.value ?: return null
    val digits = first.takeWhile { it in '0'..'9' }.length
    if (digits !in 1..2) return null
    if (first.length < digits + 2 || first[digits] != '.' || first[digits + 1] != ' ') return null
    val number = first.substring(0, digits).toIntOrNull() ?: return null
    var restStart = digits + 2
    while (restStart < first.length && first[restStart] == ' ') restStart++
    val title = first.substring(restStart)
    if (title.isEmpty() && nodes.size <= 1) return null
    val stripped =
        buildList(nodes.size) {
            if (title.isNotEmpty()) add(MdNode.Text(title))
            addAll(nodes.drop(1))
        }
    return HeadingSection(number = number, nodes = stripped, skippedChars = first.length - title.length)
}

private fun trailingAsideStart(nodes: List<MdNode>): Int {
    var end = nodes.lastIndex
    while (end >= 0) {
        val text = (nodes[end] as? MdNode.Text)?.value
        if (text != null && text.isBlank()) end-- else break
    }
    if (end < 0) return nodes.size
    var asideStart = end + 1
    while (asideStart > 0) {
        val el = (nodes[asideStart - 1] as? MdNode.Element)?.value
        if (el is MdElement.Em) asideStart-- else break
    }
    if (asideStart > end) return nodes.size
    val hasTitle = FindText.words(MdElement.P(nodes.subList(0, asideStart)), false).any { !it.isWhitespace() }
    return if (hasTitle) asideStart else nodes.size
}

@Composable
internal fun ListBlock(
    items: List<MdNode>,
    firstNumber: Int?,
    style: ProseStyle,
    crew: TranscriptCrew,
    whyChips: List<WhyChip>,
    marks: FindMarks?,
    depth: Int,
    callbacks: MarkdownCallbacks,
    inQuote: Boolean = false,
) {
    val palette = SikemuxTheme.palette
    val visible =
        remember(items) {
            items.mapIndexedNotNull { origIndex, node ->
                val li = (node as? MdNode.Element)?.value as? MdElement.Li ?: return@mapIndexedNotNull null
                if (hasVisibleContent(li.c)) origIndex to li else null
            }
        }
    if (visible.isEmpty()) return
    val starts =
        remember(items, marks) {
            if (marks != null) FindText.starts(items, separated = true, top = false, at = marks.base) else emptyList()
        }
    Column(verticalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.fillMaxWidth()) {
        visible.forEachIndexed { visibleIndex, (origIndex, li) ->
            Row(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalAlignment = Alignment.Top,
                modifier = Modifier.fillMaxWidth(),
            ) {
                ListMarker(checked = li.checked, number = firstNumber?.plus(visibleIndex), depth = depth, style = style)
                val itemStyle = if (li.checked == true) style.copy(color = palette.tertiary) else style
                MdNodeContents(
                    nodes = li.c,
                    style = itemStyle,
                    crew = crew,
                    whyChips = whyChips,
                    marks = if (origIndex in starts.indices) marks?.from(starts[origIndex]) else marks,
                    separated = false,
                    depth = depth + 1,
                    callbacks = callbacks,
                    inQuote = inQuote,
                )
            }
        }
    }
}

@Composable
private fun ListMarker(
    checked: Boolean?,
    number: Int?,
    depth: Int,
    style: ProseStyle,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    when {
        checked != null -> {
            val shape = RoundedCornerShape(4.dp)
            val lineHeightDp = with(LocalDensity.current) { style.lineHeightSp.sp.toDp() }
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier.height(lineHeightDp),
            ) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier =
                        Modifier
                            .size(15.dp)
                            .clip(shape)
                            .background(if (checked) palette.selected else Color.Transparent)
                            .border(1.dp, if (checked) palette.borderSelected else palette.borderStrong, shape),
                ) {
                    if (checked) BrandMark(vector = PhoneIcons.Check, size = 10.dp, tint = palette.accent)
                }
            }
        }
        number != null -> {
            Text(
                text = "%02d".format(number),
                style = typography.mono(11f).copy(lineHeight = style.lineHeightSp.sp),
                color = palette.accent,
                modifier = Modifier.widthIn(min = 16.dp),
            )
        }
        else -> {
            Text(
                text = "•",
                style = typography.ui(style.sizeSp).copy(lineHeight = style.lineHeightSp.sp),
                color = if (depth > 0) palette.inkDim else palette.accent,
                textAlign = TextAlign.Center,
                modifier = Modifier.width(8.dp),
            )
        }
    }
}

@Composable
internal fun DetailsBlock(
    details: MdElement.Details,
    style: ProseStyle,
    crew: TranscriptCrew,
    whyChips: List<WhyChip>,
    marks: FindMarks?,
    callbacks: MarkdownCallbacks,
) {
    val palette = SikemuxTheme.palette
    var open by remember(details) { mutableStateOf(details.open == true) }
    val shown = open || marks != null
    Column(verticalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.clickable { open = !open },
        ) {
            BrandMark(
                vector = PhoneIcons.Chevron,
                size = 10.dp,
                tint = palette.inkFaint,
                modifier = Modifier.rotate(if (shown) 90f else 0f),
            )
            Text(
                text = details.summary.ifEmpty { "Details" },
                style = SikemuxTheme.typography.ui(style.sizeSp, FontWeight.SemiBold),
                color = palette.ink,
            )
        }
        if (shown) {
            MdNodeContents(details.c, style, crew, whyChips, marks, separated = true, depth = 0, callbacks = callbacks)
        }
    }
}
