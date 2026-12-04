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

private val headingScales = floatArrayOf(1.52f, 1.24f, 0.72f)
private val headingRoom = floatArrayOf(0.61f, 1.5f, 0.4f)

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
    val level = heading.l.toInt().coerceIn(1, 6)
    val isLabel = level == 3
    val scale = headingScales.getOrNull(level - 1) ?: 1f
    val sizeSp = style.sizeSp * scale
    val topPad = if (first) 0.dp else (style.sizeSp * (headingRoom.getOrNull(level - 1) ?: 0.4f)).dp
    val tracking =
        when (level) {
            1 -> (-0.33f).sp
            2 -> (-0.18f).sp
            3 -> 1.67f.sp
            else -> 0.sp
        }
    val headingStyle =
        ProseStyle(
            sizeSp = sizeSp,
            lineHeightSp = sizeSp * if (isLabel) 1.6f else 1.3f,
            color = if (isLabel) palette.inkDim else palette.ink,
        )
    RichProseText(
        nodes = if (isLabel) capitals(heading.c, crew) else heading.c,
        style = headingStyle,
        crew = crew,
        whyChips = whyChips,
        marks = marks,
        callbacks = callbacks,
        fontWeight = FontWeight.SemiBold,
        letterSpacingSp = tracking.value,
        modifier = Modifier.padding(top = topPad),
    )
}

/** A label's prose in capitals; code, paths, links and `@agent` names keep their case, as the Mac's do. */
private fun capitals(
    nodes: List<MdNode>,
    crew: TranscriptCrew,
): List<MdNode> =
    nodes.map { node ->
        when (node) {
            is MdNode.Text -> {
                val parts = crew.split(node.value)
                MdNode.Text(parts.joinToString("") { if (it.agent == null) it.words.uppercase() else it.words })
            }
            is MdNode.Element ->
                when (val el = node.value) {
                    is MdElement.Strong -> MdNode.Element(el.copy(c = capitals(el.c, crew)))
                    is MdElement.Em -> MdNode.Element(el.copy(c = capitals(el.c, crew)))
                    is MdElement.Del -> MdNode.Element(el.copy(c = capitals(el.c, crew)))
                    is MdElement.Faint -> MdNode.Element(el.copy(c = capitals(el.c, crew)))
                    else -> node
                }
        }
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
) {
    val palette = SikemuxTheme.palette
    val starts =
        remember(items, marks) {
            if (marks != null) FindText.starts(items, separated = true, top = false, at = marks.base) else emptyList()
        }
    Column(verticalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.fillMaxWidth()) {
        items.forEachIndexed { index, node ->
            val li = (node as? MdNode.Element)?.value as? MdElement.Li ?: return@forEachIndexed
            Row(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalAlignment = Alignment.Top,
                modifier = Modifier.fillMaxWidth(),
            ) {
                ListMarker(checked = li.checked, number = firstNumber?.plus(index), depth = depth, style = style)
                val itemStyle = if (li.checked == true) style.copy(color = palette.tertiary) else style
                MdNodeContents(
                    nodes = li.c,
                    style = itemStyle,
                    crew = crew,
                    whyChips = whyChips,
                    marks = if (index in starts.indices) marks?.from(starts[index]) else marks,
                    separated = false,
                    depth = depth + 1,
                    callbacks = callbacks,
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
