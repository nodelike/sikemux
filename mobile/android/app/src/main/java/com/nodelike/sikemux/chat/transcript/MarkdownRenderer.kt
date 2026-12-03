package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.MdElement
import com.nodelike.sikemux.core.MdNode
import com.nodelike.sikemux.core.PartTree
import com.nodelike.sikemux.core.WhyChip
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.SikemuxPalette
import com.nodelike.sikemux.design.SikemuxTheme
import kotlin.math.roundToInt

@Immutable
data class ProseStyle(
    val sizeSp: Float = 14.5f,
    val lineHeightSp: Float = 23f,
    val color: Color,
    val italic: Boolean = false,
) {
    companion object {
        fun prose(palette: SikemuxPalette): ProseStyle = ProseStyle(color = palette.ink)

        fun reply(palette: SikemuxPalette): ProseStyle = ProseStyle(lineHeightSp = 24.5f, color = palette.ink)

        fun thought(palette: SikemuxPalette): ProseStyle = ProseStyle(lineHeightSp = 24.5f, color = palette.secondary)
    }
}

@Immutable
data class MarkdownCallbacks(
    val onOpenUrl: (String) -> Unit = {},
    val onOpenAgent: (String) -> Unit = {},
    val onOpenHostImage: (String) -> Unit = {},
)

fun plainBlocks(text: String): List<MdElement> =
    text.replace("\r\n", "\n")
        .split("\n\n")
        .filter { it.isNotBlank() }
        .map { MdElement.P(listOf(MdNode.Text(it))) }

@Composable
fun LongMarkdownText(
    id: String,
    text: String,
    tree: PartTree?,
    live: Boolean,
    style: ProseStyle,
    crew: TranscriptCrew,
    whyChips: List<WhyChip>,
    marks: FindMarks?,
    watched: Boolean,
    isWholeOpen: Boolean,
    onShowWhole: () -> Unit,
    callbacks: MarkdownCallbacks,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val blocks = remember(id, tree, text) { tree?.blocks ?: plainBlocks(text) }
    val cut =
        remember(blocks, isWholeOpen, marks, watched, live) {
            val forceFull = isWholeOpen || marks != null
            val liveFull = watched || live
            if (forceFull || liveFull) null else cutLongBlocks(blocks)
        }
    Column(modifier = modifier.fillMaxWidth()) {
        MarkdownRenderer(
            blocks = cut?.first ?: blocks,
            style = style,
            crew = crew,
            whyChips = whyChips,
            marks = marks,
            callbacks = callbacks,
        )
        if (cut != null) {
            val kChars = (cut.second / 1_000.0).roundToInt().coerceAtLeast(1)
            Text(
                text = "Show the rest · ${kChars}k more characters",
                style = typography.ui(12.5f, FontWeight.Medium),
                color = palette.tertiary,
                modifier =
                    Modifier
                        .clickable { onShowWhole() }
                        .padding(top = 6.dp, bottom = 4.dp),
            )
        }
    }
}

private const val LONG_TEXT_LIMIT = 20_000

private fun cutLongBlocks(blocks: List<MdElement>): Pair<List<MdElement>, Int>? {
    val lengths = blocks.map { FindText.words(it, separated = false).length }
    val total = lengths.sum()
    if (total <= LONG_TEXT_LIMIT) return null
    var kept = 0
    var count = 0
    while (count < blocks.size && kept + lengths[count] <= LONG_TEXT_LIMIT) {
        kept += lengths[count]
        count += 1
    }
    val head =
        if (count > 0) {
            blocks.take(count)
        } else {
            val first = blocks[0]
            listOf(
                if (first is MdElement.Pre) {
                    first.copy(v = first.v.take(LONG_TEXT_LIMIT))
                } else {
                    MdElement.P(listOf(MdNode.Text(FindText.words(first, separated = false).take(LONG_TEXT_LIMIT))))
                },
            )
        }
    val hidden = total - if (count > 0) kept else LONG_TEXT_LIMIT
    return if (hidden < LONG_TEXT_LIMIT / 10) null else head to hidden
}

@Composable
fun MarkdownRenderer(
    blocks: List<MdElement>,
    style: ProseStyle,
    crew: TranscriptCrew = TranscriptCrew.Empty,
    whyChips: List<WhyChip> = emptyList(),
    marks: FindMarks? = null,
    callbacks: MarkdownCallbacks = MarkdownCallbacks(),
    modifier: Modifier = Modifier,
) {
    val starts =
        remember(blocks, marks) {
            if (marks != null) {
                FindText.starts(blocks.map { MdNode.Element(it) }, separated = true, top = true)
            } else {
                emptyList()
            }
        }
    Column(
        verticalArrangement = Arrangement.spacedBy(12.dp),
        modifier = modifier.fillMaxWidth(),
    ) {
        blocks.forEachIndexed { index, block ->
            val prev = blocks.getOrNull(index - 1)
            val isLead = prev is MdElement.H && prev.l == 1L && block is MdElement.P
            MdBlockView(
                block = block,
                style = style,
                crew = crew,
                whyChips = whyChips,
                marks = if (index in starts.indices) marks?.from(starts[index]) else marks,
                first = index == 0,
                lead = isLead,
                depth = 0,
                callbacks = callbacks,
            )
        }
    }
}

@Composable
internal fun MdBlockView(
    block: MdElement,
    style: ProseStyle,
    crew: TranscriptCrew,
    whyChips: List<WhyChip>,
    marks: FindMarks?,
    first: Boolean,
    lead: Boolean,
    depth: Int,
    callbacks: MarkdownCallbacks,
) {
    val palette = SikemuxTheme.palette
    when (block) {
        is MdElement.Pre -> CodeBlockCard(lang = block.lang.orEmpty(), name = block.name, text = block.v)
        is MdElement.H -> HeadingBlock(block, style, crew, whyChips, marks, first, callbacks)
        is MdElement.Ul -> ListBlock(block.c, null, style, crew, whyChips, marks, depth, callbacks)
        is MdElement.Ol ->
            ListBlock(block.c, (block.start ?: 1L).toInt(), style, crew, whyChips, marks, depth, callbacks)
        is MdElement.Quote -> {
            val quoted = style.copy(italic = true)
            Row(modifier = Modifier.fillMaxWidth()) {
                Box(modifier = Modifier.width(2.dp).height(22.dp).background(palette.accent))
                Spacer(modifier = Modifier.width(14.dp))
                MdNodeContents(
                    nodes = block.c,
                    style = quoted,
                    crew = crew,
                    whyChips = whyChips,
                    marks = marks,
                    separated = true,
                    depth = depth,
                    callbacks = callbacks,
                )
            }
        }
        MdElement.Hr -> Hairline(color = palette.borderStrong, modifier = Modifier.padding(vertical = 4.dp))
        is MdElement.Table -> TableBlock(block, style, crew, whyChips, callbacks)
        is MdElement.Fndef -> {
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.padding(start = 2.dp)) {
                Text(
                    text = block.n.toString(),
                    style = SikemuxTheme.typography.ui(10f),
                    color = palette.accent,
                    modifier = Modifier.padding(top = 3.dp),
                )
                MdNodeContents(
                    nodes = block.c,
                    style = ProseStyle(sizeSp = 12.5f, lineHeightSp = style.lineHeightSp, color = palette.secondary),
                    crew = crew,
                    whyChips = whyChips,
                    marks = marks,
                    separated = false,
                    depth = depth,
                    callbacks = callbacks,
                )
            }
        }
        is MdElement.Details -> DetailsBlock(block, style, crew, whyChips, marks, callbacks)
        is MdElement.P -> {
            val set = if (lead) style.copy(sizeSp = style.sizeSp * 1.07f) else style
            RichProseText(block.c, set, crew, whyChips, marks, callbacks)
        }
        else -> RichProseText(listOf(MdNode.Element(block)), style, crew, whyChips, marks, callbacks)
    }
}

private fun isBlockNode(node: MdNode): Boolean {
    val el = (node as? MdNode.Element)?.value ?: return false
    return el is MdElement.P || el is MdElement.H || el is MdElement.Quote || el is MdElement.Ul ||
        el is MdElement.Ol || el is MdElement.Pre || el is MdElement.Hr || el is MdElement.Table ||
        el is MdElement.Fndef || el is MdElement.Details
}

@Composable
internal fun MdNodeContents(
    nodes: List<MdNode>,
    style: ProseStyle,
    crew: TranscriptCrew,
    whyChips: List<WhyChip>,
    marks: FindMarks?,
    separated: Boolean,
    depth: Int,
    callbacks: MarkdownCallbacks,
) {
    val starts =
        remember(nodes, marks, separated) {
            if (marks != null) {
                FindText.starts(nodes, separated = separated, top = false, at = marks.base)
            } else {
                emptyList()
            }
        }
    val groups = remember(nodes, starts) { groupInlineAndBlockNodes(nodes, starts) }
    Column(verticalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
        for (group in groups) {
            when (group) {
                is NodeChunk.Block ->
                    MdBlockView(
                        block = group.element,
                        style = style,
                        crew = crew,
                        whyChips = whyChips,
                        marks = marks?.from(group.start),
                        first = false,
                        lead = false,
                        depth = depth,
                        callbacks = callbacks,
                    )
                is NodeChunk.Inline ->
                    RichProseText(group.nodes, style, crew, whyChips, marks?.from(group.start), callbacks)
            }
        }
    }
}

private sealed interface NodeChunk {
    val start: Int

    data class Block(val element: MdElement, override val start: Int) : NodeChunk

    data class Inline(val nodes: MutableList<MdNode>, override val start: Int) : NodeChunk
}

private fun groupInlineAndBlockNodes(
    nodes: List<MdNode>,
    starts: List<Int>,
): List<NodeChunk> {
    val out = ArrayList<NodeChunk>()
    nodes.forEachIndexed { idx, node ->
        val start = starts.getOrElse(idx) { 0 }
        if (isBlockNode(node) && node is MdNode.Element) {
            out.add(NodeChunk.Block(node.value, start))
        } else {
            val last = out.lastOrNull()
            if (last is NodeChunk.Inline) {
                last.nodes.add(node)
            } else {
                out.add(NodeChunk.Inline(mutableListOf(node), start))
            }
        }
    }
    return out
}
