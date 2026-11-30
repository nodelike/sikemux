package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.core.DiffLine
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxPalette
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.mixedWith

@Immutable
sealed interface CollapsedDiffRow {
    @Immutable
    data class Line(val line: DiffLine) : CollapsedDiffRow

    @Immutable
    data class Gap(val count: Int) : CollapsedDiffRow
}

object DiffText {
    fun fenced(
        text: String,
        language: String?,
    ): List<DiffLine>? {
        val raw = splitLines(text)
        if (raw.size < 2 || raw.size > 400) return null
        val signed = raw.filter { it.startsWith("+") || it.startsWith("-") }
        if (language != "diff" && language != "patch") {
            val shaped = raw.count { it.isEmpty() || it[0] in "-+@ " }
            val hasBoth = raw.any { it.startsWith("+") } && raw.any { it.startsWith("-") }
            if (!hasBoth || signed.size < 2 || shaped < raw.size * 0.8) return null
        }
        if (signed.isEmpty()) return null
        val out =
            raw.map { line ->
                val sign =
                    when {
                        line.startsWith("+") -> "+"
                        line.startsWith("-") -> "-"
                        else -> " "
                    }
                val body = if (line.isNotEmpty() && line[0] in "-+ ") line.substring(1) else line
                DiffLine(sign = sign, text = body)
            }.toMutableList()
        markPairs(out)
        return out
    }

    fun collapse(
        lines: List<DiffLine>,
        context: Int,
    ): List<CollapsedDiffRow> {
        if (lines.isEmpty()) return emptyList()
        val keep = BooleanArray(lines.size)
        for ((index, line) in lines.withIndex()) {
            if (line.sign != " ") {
                val lo = maxOf(0, index - context)
                val hi = minOf(lines.lastIndex, index + context)
                for (i in lo..hi) keep[i] = true
            }
        }
        val rows = ArrayList<CollapsedDiffRow>()
        var run = 0
        for ((index, line) in lines.withIndex()) {
            if (keep[index]) {
                if (run > 0) {
                    rows.add(CollapsedDiffRow.Gap(run))
                    run = 0
                }
                rows.add(CollapsedDiffRow.Line(line))
            } else {
                run += 1
            }
        }
        if (run > 0) rows.add(CollapsedDiffRow.Gap(run))
        return rows
    }

    private fun splitLines(text: String): List<String> {
        if (text.isEmpty()) return emptyList()
        val parts = text.split('\n').toMutableList()
        if (parts.size > 1 && parts.last().isEmpty()) parts.removeAt(parts.lastIndex)
        return parts
    }

    private fun markPairs(lines: MutableList<DiffLine>) {
        if (lines.size < 2) return
        for (i in 0 until lines.lastIndex) {
            markPairAt(lines, i)
        }
    }

    private fun markPairAt(
        lines: MutableList<DiffLine>,
        i: Int,
    ) {
        val isolatedPair =
            lines[i].sign == "-" && lines[i + 1].sign == "+" &&
                (i == 0 || lines[i - 1].sign != "-") &&
                (i + 2 >= lines.size || lines[i + 2].sign != "+")
        if (!isolatedPair) return
        val a = lines[i].text
        val b = lines[i + 1].text
        if (a.length > 200 || b.length > 200) return
        var start = 0
        while (start < a.length && start < b.length && a[start] == b[start]) start += 1
        var end = 0
        while (end < a.length - start && end < b.length - start && a[a.length - 1 - end] == b[b.length - 1 - end]) {
            end += 1
        }
        val shared = start + end
        if (shared < 3 || shared < minOf(a.length, b.length) * 0.25) return
        lines[i] = lines[i].copy(mark = listOf(start.toLong(), (a.length - end).toLong()))
        lines[i + 1] = lines[i + 1].copy(mark = listOf(start.toLong(), (b.length - end).toLong()))
    }
}

@Immutable
private data class DiffInks(
    val number: Color,
    val addedNumber: Color,
    val deletedNumber: Color,
    val addedText: Color,
    val deletedText: Color,
) {
    companion object {
        fun from(palette: SikemuxPalette): DiffInks =
            DiffInks(
                number = palette.inkFaint.mixedWith(palette.sunken, 0.5f),
                addedNumber = palette.gitAdded.mixedWith(palette.sunken, 0.38f),
                deletedNumber = palette.gitDeleted.mixedWith(palette.sunken, 0.38f),
                addedText = palette.gitAdded.mixedWith(palette.ink, 0.22f),
                deletedText = palette.gitDeleted.mixedWith(palette.ink, 0.25f),
            )
    }
}

@Composable
fun DiffCountsText(
    adds: Long,
    dels: Long,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val text =
        remember(adds, dels, palette) {
            buildAnnotatedString {
                pushStyle(SpanStyle(color = palette.gitAdded))
                append("+$adds")
                pop()
                append(" ")
                pushStyle(SpanStyle(color = palette.gitDeleted))
                append("−$dels")
                pop()
            }
        }
    Text(text = text, style = typography.mono(10.5f), maxLines = 1, modifier = modifier)
}

@Composable
fun DiffBody(
    lines: List<DiffLine>,
    foldKey: String,
    waiting: String?,
    isFoldOpen: (String, Boolean) -> Boolean,
    setFold: (String, Boolean) -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val expandedContext = isFoldOpen("$foldKey/context", false)
    val showAllRows = isFoldOpen("$foldKey/rows", false)
    val rows =
        remember(lines, expandedContext) {
            DiffText.collapse(lines, context = if (expandedContext) Int.MAX_VALUE / 4 else 3)
        }
    val shown = remember(rows, showAllRows) { if (showAllRows) rows else rows.take(120) }
    val hiddenCount = rows.size - shown.size

    Column(
        modifier =
            modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(8.dp))
                .background(palette.sunken),
    ) {
        if (waiting != null) {
            Text(
                text = waiting,
                style = typography.mono(10.5f),
                color = palette.inkFaint,
                modifier = Modifier.padding(horizontal = 10.dp, vertical = 7.dp),
            )
        }
        if (shown.isNotEmpty()) {
            DiffRows(
                rows = shown,
                numbered = true,
                onExpandGap = { setFold("$foldKey/context", true) },
            )
        }
        if (hiddenCount > 0) {
            Text(
                text = "Show $hiddenCount more lines",
                style = typography.ui(11f),
                color = palette.inkDim,
                modifier =
                    Modifier
                        .fillMaxWidth()
                        .clickable { setFold("$foldKey/rows", true) }
                        .padding(horizontal = 10.dp, vertical = 7.dp),
            )
        }
    }
}

@Composable
fun DiffRows(
    rows: List<CollapsedDiffRow>,
    numbered: Boolean,
    modifier: Modifier = Modifier,
    onExpandGap: (() -> Unit)? = null,
) {
    val palette = SikemuxTheme.palette
    val inks = remember(palette) { DiffInks.from(palette) }
    val scroll = rememberScrollState()

    Column(
        modifier =
            modifier
                .fillMaxWidth()
                .horizontalScroll(scroll)
                .padding(vertical = 4.dp),
    ) {
        for (row in rows) {
            when (row) {
                is CollapsedDiffRow.Line -> DiffRowItem(line = row.line, numbered = numbered, inks = inks)
                is CollapsedDiffRow.Gap -> DiffGapRow(count = row.count, onClick = onExpandGap)
            }
        }
    }
}

@Composable
private fun DiffGapRow(
    count: Int,
    onClick: (() -> Unit)?,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .height(26.dp)
                .then(if (onClick != null) Modifier.clickable(onClick = onClick) else Modifier)
                .padding(start = 70.dp, end = 12.dp),
    ) {
        BrandMark(vector = PhoneIcons.Chevron, size = 9.dp, tint = palette.inkDim)
        Text(
            text = if (count == 1) "1 more line" else "$count more lines",
            style = typography.ui(11f),
            color = palette.inkDim,
        )
    }
}

private data class DiffLineStyle(
    val bg: Color,
    val numColor: Color,
    val textColor: Color,
    val signText: String,
    val signColor: Color,
)

private fun diffLineStyle(
    sign: String,
    palette: SikemuxPalette,
    inks: DiffInks,
): DiffLineStyle =
    when (sign) {
        "+" ->
            DiffLineStyle(palette.gitAdded.copy(alpha = 0.09f), inks.addedNumber, inks.addedText, "+", palette.gitAdded)
        "-" ->
            DiffLineStyle(
                palette.gitDeleted.copy(alpha = 0.09f),
                inks.deletedNumber,
                inks.deletedText,
                "−",
                palette.gitDeleted,
            )
        else -> DiffLineStyle(Color.Transparent, inks.number, palette.inkDim, "", palette.inkFaint)
    }

@Composable
private fun DiffRowItem(
    line: DiffLine,
    numbered: Boolean,
    inks: DiffInks,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val style = remember(line.sign, palette, inks) { diffLineStyle(line.sign, palette, inks) }
    val annotated =
        remember(line.text, line.mark, line.sign, palette) {
            buildDiffLineText(line, line.sign == "-", palette)
        }

    Row(
        verticalAlignment = Alignment.Top,
        modifier =
            Modifier
                .fillMaxWidth()
                .background(style.bg)
                .padding(start = if (numbered) 0.dp else 4.dp, end = 10.dp),
    ) {
        if (numbered) {
            DiffLineNumber(line.oldLine, style.numColor)
            DiffLineNumber(line.newLine, style.numColor)
        }
        Box(contentAlignment = Alignment.Center, modifier = Modifier.width(14.dp)) {
            Text(text = style.signText, style = typography.mono(11f).copy(lineHeight = 19.sp), color = style.signColor)
        }
        Text(
            text = annotated,
            style = typography.mono(11f).copy(lineHeight = 19.sp),
            color = style.textColor,
            softWrap = false,
        )
    }
}

private fun buildDiffLineText(
    line: DiffLine,
    deleted: Boolean,
    palette: SikemuxPalette,
): androidx.compose.ui.text.AnnotatedString {
    val mark = line.mark
    if (mark == null || mark.size != 2) return buildAnnotatedString { append(line.text) }
    val start = mark[0].toInt().coerceIn(0, line.text.length)
    val end = mark[1].toInt().coerceIn(start, line.text.length)
    val hl = (if (deleted) palette.gitDeleted else palette.gitAdded).copy(alpha = 0.26f)
    return buildAnnotatedString {
        append(line.text.substring(0, start))
        pushStyle(SpanStyle(background = hl))
        append(line.text.substring(start, end))
        pop()
        append(line.text.substring(end))
    }
}

@Composable
private fun DiffLineNumber(
    value: Long?,
    color: Color,
) {
    Text(
        text = value?.toString().orEmpty(),
        style = SikemuxTheme.typography.mono(10f).copy(lineHeight = 19.sp),
        color = color,
        textAlign = TextAlign.End,
        modifier = Modifier.width(28.dp).padding(end = 6.dp),
    )
}
