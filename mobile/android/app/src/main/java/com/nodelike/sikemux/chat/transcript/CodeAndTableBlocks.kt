package com.nodelike.sikemux.chat.transcript

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.core.MdAlign
import com.nodelike.sikemux.core.MdElement
import com.nodelike.sikemux.core.MdNode
import com.nodelike.sikemux.core.WhyChip
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.mixedWith
import com.nodelike.sikemux.haptics.Haptics
import kotlinx.coroutines.delay

private const val COPIED_RESET_MS = 1_800L

internal fun copyToClipboard(
    context: Context,
    text: String,
    label: String = "Sikemux",
) {
    val manager = context.getSystemService(ClipboardManager::class.java) ?: return
    manager.setPrimaryClip(ClipData.newPlainText(label, text))
}

private fun tableInlineNode(node: MdNode): String =
    when (node) {
        is MdNode.Text -> node.value.replace("|", "\\|")
        is MdNode.Element -> tableInlineElement(node.value)
    }

private fun tableInlineElement(el: MdElement): String =
    when (el) {
        is MdElement.Code -> "`${el.v.replace("|", "\\|")}`"
        is MdElement.Strong -> "**${el.c.joinToString("", transform = ::tableInlineNode)}**"
        is MdElement.Em -> "*${el.c.joinToString("", transform = ::tableInlineNode)}*"
        is MdElement.Del -> "~~${el.c.joinToString("", transform = ::tableInlineNode)}~~"
        is MdElement.A -> "[${el.c.joinToString("", transform = ::tableInlineNode)}](${el.href})"
        is MdElement.Img -> "![${el.alt}](${el.src})"
        MdElement.Br -> "<br>"
        is MdElement.Fnref -> "[^${el.n}]"
        else -> el.childrenOrNull().orEmpty().joinToString("", transform = ::tableInlineNode)
    }

fun tableToMarkdown(table: MdElement.Table): String {
    fun formatRow(cells: List<List<MdNode>>): String =
        "| " + cells.joinToString(" | ") { cell -> cell.joinToString("", transform = ::tableInlineNode) } + " |"
    val rule =
        table.align.joinToString(" | ") { align ->
            when (align) {
                MdAlign.CENTER -> ":---:"
                MdAlign.RIGHT -> "---:"
                MdAlign.LEFT -> ":---"
                else -> "---"
            }
        }
    val head = table.head ?: List(table.align.size) { emptyList() }
    val lines = ArrayList<String>(table.rows.size + 2)
    lines.add(formatRow(head))
    lines.add("| $rule |")
    table.rows.forEach { lines.add(formatRow(it)) }
    return lines.joinToString("\n")
}

private val shellLangs =
    setOf(
        "console", "terminal", "shell-session", "shellsession", "sh-session",
        "fish", "nu", "ksh", "csh", "tcsh", "sh", "bash", "zsh", "shell",
    )

private fun resolveCodeHeader(
    lang: String,
    name: String?,
    code: String,
): Pair<String, Boolean> {
    if (name != null) return name to true
    val lower = lang.lowercase()
    val typed = if (lang.isEmpty()) code.startsWith("$ ") else lower in shellLangs
    return if (typed) "Terminal" to false else (lang.ifEmpty { "Code" }) to true
}

@Composable
fun CodeBlockCard(
    lang: String,
    name: String?,
    text: String,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val context = LocalContext.current
    var copied by remember { mutableStateOf(false) }
    LaunchedEffect(copied) {
        if (copied) {
            delay(COPIED_RESET_MS)
            copied = false
        }
    }
    val code = remember(text) { text.removeSuffix("\n") }
    val (title, numbered) = remember(lang, name, code) { resolveCodeHeader(lang, name, code) }
    val folder = remember(name, title) { name?.substringBeforeLast('/', "")?.takeIf { it.isNotEmpty() } }
    val file = remember(name, title) { name?.substringAfterLast('/') ?: title }
    val diffLines = remember(text, lang) { DiffText.fenced(text, lang.ifEmpty { null }) }
    val lineCount = remember(code, numbered) { if (numbered && '\n' in code) code.count { it == '\n' } + 1 else 0 }
    val shape = RoundedCornerShape(12.dp)

    Column(
        modifier =
            modifier
                .fillMaxWidth()
                .clip(shape)
                .background(palette.raised)
                .border(1.dp, palette.border, shape),
    ) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.fillMaxWidth().height(38.dp).padding(start = 14.dp, end = 8.dp),
        ) {
            BrandMark(
                vector = if (numbered) PhoneIcons.File else PhoneIcons.Terminal,
                size = 13.dp,
                tint = palette.inkFaint,
            )
            Text(
                text = file,
                style = typography.ui(12f, FontWeight.Medium),
                color = palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (folder != null) {
                Text(
                    text = folder,
                    style = typography.ui(11.5f),
                    color = palette.inkFaint,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
            } else {
                Spacer(modifier = Modifier.weight(1f))
            }
            CopyPillButton(copied = copied) {
                copyToClipboard(context, code, label = file)
                Haptics.copy()
                copied = true
            }
        }
        if (diffLines != null) {
            DiffRows(rows = diffLines.map { CollapsedDiffRow.Line(it) }, numbered = false)
        } else {
            val scroll = rememberScrollState()
            SelectionContainer {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(14.dp),
                    modifier =
                        Modifier
                            .fillMaxWidth()
                            .horizontalScroll(scroll)
                            .padding(start = if (lineCount > 0) 8.dp else 16.dp, end = 16.dp, bottom = 14.dp),
                ) {
                    if (lineCount > 0) {
                        val nums = remember(lineCount) { (1..lineCount).joinToString("\n") }
                        Text(
                            text = nums,
                            style = typography.mono(12f).copy(lineHeight = 20.sp),
                            color = palette.inkFaint.mixedWith(palette.raised, 0.5f),
                            textAlign = TextAlign.End,
                            modifier = Modifier.width(24.dp),
                        )
                    }
                    Text(
                        text = code,
                        style = typography.mono(12f).copy(lineHeight = 20.sp),
                        color = palette.ink,
                        softWrap = false,
                    )
                }
            }
        }
    }
}

@Composable
internal fun CopyPillButton(
    copied: Boolean,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            modifier
                .clip(RoundedCornerShape(7.dp))
                .clickable(onClick = onClick)
                .padding(horizontal = 8.dp, vertical = 5.dp),
    ) {
        BrandMark(
            vector = if (copied) PhoneIcons.Check else PhoneIcons.Copy,
            size = 12.dp,
            tint = if (copied) palette.live else palette.inkFaint,
        )
        Text(
            text = if (copied) "Copied" else "Copy",
            style = typography.ui(11.5f, FontWeight.Medium),
            color = if (copied) palette.live else palette.inkDim,
        )
    }
}

@Composable
internal fun TableBlock(
    table: MdElement.Table,
    style: ProseStyle,
    crew: TranscriptCrew,
    whyChips: List<WhyChip>,
    callbacks: MarkdownCallbacks,
) {
    val palette = SikemuxTheme.palette
    val context = LocalContext.current
    var copied by remember { mutableStateOf(false) }
    LaunchedEffect(copied) {
        if (copied) {
            delay(COPIED_RESET_MS)
            copied = false
        }
    }
    val scroll = rememberScrollState()
    val widths =
        remember(table) {
            table.align.indices.map { col ->
                var w = FindText.words(MdElement.P(table.head?.getOrNull(col).orEmpty()), false).length * 9f
                for (r in table.rows) {
                    w = maxOf(w, FindText.words(MdElement.P(r.getOrNull(col).orEmpty()), false).length * 7.4f)
                }
                w.coerceIn(56f, 240f) + 20f
            }
        }
    val shape = RoundedCornerShape(8.dp)
    Box(
        modifier =
            Modifier
                .fillMaxWidth()
                .clip(shape)
                .border(1.dp, palette.border, shape),
    ) {
        Column(modifier = Modifier.horizontalScroll(scroll)) {
            table.head?.let { head ->
                TableRowView(
                    cells = head,
                    widths = widths,
                    aligns = table.align,
                    head = true,
                    style = style,
                    crew = crew,
                    whyChips = whyChips,
                    callbacks = callbacks,
                )
                Hairline(color = palette.borderStrong)
            }
            table.rows.forEachIndexed { idx, cells ->
                TableRowView(
                    cells = cells,
                    widths = widths,
                    aligns = table.align,
                    head = false,
                    style = style,
                    crew = crew,
                    whyChips = whyChips,
                    callbacks = callbacks,
                )
                if (idx < table.rows.lastIndex) Hairline(color = palette.border)
            }
        }
        CopyPillButton(
            copied = copied,
            modifier =
                Modifier
                    .align(Alignment.TopEnd)
                    .padding(3.dp)
                    .background(palette.raised, RoundedCornerShape(6.dp)),
        ) {
            copyToClipboard(context, tableToMarkdown(table), label = "Table")
            Haptics.copy()
            copied = true
        }
    }
}

@Composable
private fun TableRowView(
    cells: List<List<MdNode>>,
    widths: List<Float>,
    aligns: List<MdAlign?>,
    head: Boolean,
    style: ProseStyle,
    crew: TranscriptCrew,
    whyChips: List<WhyChip>,
    callbacks: MarkdownCallbacks,
) {
    val palette = SikemuxTheme.palette
    val cellStyle =
        if (head) {
            ProseStyle(sizeSp = 12f, lineHeightSp = 19f, color = palette.secondary)
        } else {
            ProseStyle(sizeSp = 13.5f, lineHeightSp = 19f, color = style.color)
        }
    Row(modifier = Modifier.background(if (head) palette.active else Color.Transparent)) {
        widths.forEachIndexed { col, widthDp ->
            val nodes = cells.getOrNull(col).orEmpty()
            val textAlign =
                when (aligns.getOrNull(col)) {
                    MdAlign.CENTER -> TextAlign.Center
                    MdAlign.RIGHT -> TextAlign.End
                    else -> TextAlign.Start
                }
            Box(modifier = Modifier.width(widthDp.dp).padding(horizontal = 10.dp, vertical = 6.dp)) {
                if (head) {
                    Text(
                        text = FindText.words(MdElement.P(nodes), false).uppercase(),
                        style = SikemuxTheme.typography.ui(12f, FontWeight.SemiBold).copy(letterSpacing = 0.6.sp),
                        color = palette.secondary,
                        textAlign = textAlign,
                        modifier = Modifier.fillMaxWidth(),
                    )
                } else {
                    RichProseText(nodes, cellStyle, crew, whyChips, null, callbacks, textAlign = textAlign)
                }
            }
        }
    }
}
