package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.ChatDetail
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.ToolDetail
import com.nodelike.sikemux.core.ToolIntent
import com.nodelike.sikemux.core.ToolRow
import com.nodelike.sikemux.core.ToolStatus
import com.nodelike.sikemux.core.normalized
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.ShimmerText
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics

@Composable
fun ToolGroupView(
    id: String,
    parts: List<ChatPart.Tool>,
    live: Boolean,
    provider: String,
    crew: TranscriptCrew,
    isFoldOpen: (String, Boolean) -> Boolean,
    setFold: (String, Boolean) -> Unit,
    loadDetail: (suspend (String, Boolean) -> ToolDetail)?,
    onOpenAgent: (String) -> Unit,
    onOpenImage: (ImageBitmap, String) -> Unit,
    modifier: Modifier = Modifier,
    detail: ChatDetail = ChatDetail.QUIET,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val current = parts.firstOrNull { it.tool.isRunning }
    val hasFailure = remember(parts) { parts.any(ChatDetailFolding::isToolFailure) }
    val said = current?.tool?.description
    val spentMs = remember(parts) { totalToolDurationMs(parts) }
    val total = remember(parts) { parts.sumOf { (it.tool.row.times ?: 1L).toInt() } }
    val callsLabel = ChatWords.calls(total)
    val defaultOpen = live || current != null || hasFailure || detail.normalized() == ChatDetail.FULL
    val open = isFoldOpen(id, defaultOpen)
    val kindWidthDp =
        remember(parts) {
            val chars = parts.maxOfOrNull { ChatWords.toolKind(it.tool).length }?.coerceIn(4, 16) ?: 4
            (chars * 6.9f + 4f).dp
        }

    Column(modifier = modifier.fillMaxWidth().padding(vertical = 6.dp)) {
        ToolGroupHeader(
            current = current,
            said = said,
            callsLabel = callsLabel,
            total = total,
            spentMs = spentMs,
            open = open,
            onToggle = {
                Haptics.treeFold(!open)
                setFold(id, !open)
            },
        )
        if (open) {
            Column(modifier = Modifier.fillMaxWidth().padding(start = 6.dp)) {
                parts.forEachIndexed { index, part ->
                    ToolRowItem(
                        part = part,
                        group = id,
                        last = index == parts.lastIndex,
                        kindWidthDp = kindWidthDp.value,
                        provider = provider,
                        crew = crew,
                        isFoldOpen = isFoldOpen,
                        setFold = setFold,
                        loadDetail = loadDetail,
                        onOpenAgent = onOpenAgent,
                        onOpenImage = onOpenImage,
                    )
                }
            }
        }
    }
}

@Composable
private fun ToolRowItem(
    part: ChatPart.Tool,
    group: String,
    last: Boolean,
    kindWidthDp: Float,
    provider: String,
    crew: TranscriptCrew,
    isFoldOpen: (String, Boolean) -> Boolean,
    setFold: (String, Boolean) -> Unit,
    loadDetail: (suspend (String, Boolean) -> ToolDetail)?,
    onOpenAgent: (String) -> Unit,
    onOpenImage: (ImageBitmap, String) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val tool = part.tool
    val (icon, tint) = toolVisual(tool, palette)
    val running = tool.isRunning
    val command = if (tool.kind == "execute") tool.title.trim() else null
    val canOpen =
        part.diff != null || part.output != null || part.failure != null ||
            (command != null && (running || command != tool.row.target))
    val foldKey = "$group/${part.id}"
    val open = isFoldOpen(foldKey, canOpen && ChatDetailFolding.isToolFailure(part))
    val elapsed =
        when {
            tool.status == ToolStatus.CANCELLED -> "stopped"
            part.startedAt != null && part.endedAt != null ->
                ChatWords.duration((part.endedAt - part.startedAt).toDouble())
            else -> null
        }

    Column(
        modifier =
            Modifier
                .fillMaxWidth()
                .alpha(if (tool.status == ToolStatus.CANCELLED) 0.6f else 1f),
    ) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
            modifier =
                Modifier
                    .fillMaxWidth()
                    .defaultMinSize(minHeight = 24.dp)
                    .toolRowSpine(
                        last = last,
                        spineColor = palette.treeSpine,
                        tickColor = palette.treeTick,
                    )
                    .then(
                        if (canOpen) {
                            Modifier.clickable {
                                Haptics.treeFold(!open)
                                setFold(foldKey, !open)
                            }
                        } else {
                            Modifier
                        },
                    ),
        ) {
            Spacer(modifier = Modifier.width(10.dp))
            BrandMark(vector = icon, size = 12.dp, tint = tint)
            Text(
                text = ChatWords.toolKind(tool),
                style = typography.mono(11.5f),
                color = tint,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.width(kindWidthDp.dp),
            )
            ToolRowTarget(
                row = tool.row,
                running = running,
                provider = provider,
                crew = crew,
                onOpenAgent = onOpenAgent,
                modifier = Modifier.weight(1f),
            )
            ToolRowMetrics(part = part, running = running, elapsed = elapsed, canOpen = canOpen, open = open)
        }
        if (open) {
            ToolDetailSection(
                part = part,
                command = command?.takeIf { it != tool.row.target },
                group = group,
                isFoldOpen = isFoldOpen,
                setFold = setFold,
                loadDetail = loadDetail,
                onOpenImage = onOpenImage,
                modifier =
                    Modifier
                        .then(if (!last) Modifier.toolDetailSpine(palette.treeSpine) else Modifier)
                        .padding(start = 18.dp, top = 4.dp, bottom = 6.dp),
            )
        }
    }
}

@Composable
private fun ToolRowTarget(
    row: ToolRow,
    running: Boolean,
    provider: String,
    crew: TranscriptCrew,
    onOpenAgent: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val agents = row.agents
    when {
        !agents.isNullOrEmpty() ->
            AgentToolTargets(
                row = row,
                agents = agents,
                running = running,
                provider = provider,
                crew = crew,
                onOpenAgent = onOpenAgent,
                modifier = modifier,
            )
        running -> {
            val runningLabel = row.target + (row.detail?.let { " $it" }.orEmpty())
            ShimmerText(
                text = runningLabel,
                style = typography.mono(11.5f),
                baseColor = palette.inkDim,
                highlightColor = palette.ink,
                modifier = modifier,
            )
        }
        else ->
            Row(
                horizontalArrangement = Arrangement.spacedBy(4.dp),
                verticalAlignment = Alignment.CenterVertically,
                modifier = modifier,
            ) {
                Text(
                    text = row.target,
                    style = typography.mono(11.5f),
                    color = palette.ink,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                row.detail?.let { detail ->
                    Text(
                        text = detail,
                        style = typography.mono(11.5f),
                        color = palette.inkDim,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
    }
}

@Composable
private fun ToolRowMetrics(
    part: ChatPart.Tool,
    running: Boolean,
    elapsed: String?,
    canOpen: Boolean,
    open: Boolean,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    part.diff?.let { DiffCountsText(adds = it.adds, dels = it.dels) }
    part.tool.row.times?.let { times ->
        Text(text = "×$times", style = typography.mono(10.5f), color = palette.inkDim)
    }
    if (running) {
        LiveElapsedSeconds(sinceMs = part.startedAt ?: System.currentTimeMillis())
    } else if (elapsed != null) {
        Text(text = elapsed, style = typography.mono(10.5f), color = palette.inkDim)
    }
    if (canOpen) {
        BrandMark(
            vector = PhoneIcons.Chevron,
            size = 10.dp,
            tint = palette.inkDim.copy(alpha = if (open) 1f else 0.55f),
            modifier = Modifier.rotate(if (open) 90f else 0f),
        )
    }
}

@Composable
private fun AgentToolTargets(
    row: ToolRow,
    agents: List<String>,
    running: Boolean,
    provider: String,
    crew: TranscriptCrew,
    onOpenAgent: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val started = row.intent == ToolIntent.START
    val textStyle = if (started) typography.ui(12.5f) else typography.mono(11.5f)
    Row(
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier = modifier,
    ) {
        AgentPillsRow(row = row, agents = agents, provider = provider, crew = crew, onOpenAgent = onOpenAgent)
        row.detail?.let { detail ->
            if (started && running) {
                ShimmerText(
                    text = detail,
                    style = textStyle,
                    baseColor = palette.inkDim,
                    highlightColor = palette.ink,
                    modifier = Modifier.weight(1f, fill = false).padding(start = 4.dp),
                )
            } else {
                Text(
                    text = detail,
                    style = textStyle,
                    color = if (started) palette.ink else palette.inkDim,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f, fill = false).padding(start = 4.dp),
                )
            }
        }
        if (started && row.model != null) {
            Text(
                text = "· ${ChatWords.modelName(row.model)}",
                style = textStyle,
                color = palette.inkDim,
                maxLines = 1,
            )
        }
    }
}

private fun totalToolDurationMs(parts: List<ChatPart.Tool>): Double =
    parts.sumOf { part ->
        val start = part.startedAt
        val end = part.endedAt
        if (start != null && end != null) (end - start).toDouble() else 0.0
    }

@Composable
private fun ToolGroupHeader(
    current: ChatPart.Tool?,
    said: String?,
    callsLabel: String,
    total: Int,
    spentMs: Double,
    open: Boolean,
    onToggle: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.defaultMinSize(minHeight = 24.dp).clickable(onClick = onToggle),
    ) {
        if (current != null) {
            ShimmerText(
                text = said ?: callsLabel,
                style = typography.ui(12.5f),
                baseColor = if (said != null) palette.secondary else palette.inkDim,
                highlightColor = palette.ink,
                modifier = Modifier.weight(1f, fill = false),
            )
        } else {
            Text(
                text = callsLabel,
                style = typography.ui(12.5f),
                color = palette.inkDim,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        if (said != null && total > 1) {
            Text(text = ChatWords.callCount(total), style = typography.mono(11f), color = palette.inkDim)
        }
        if (current != null) {
            LiveElapsedSeconds(sinceMs = current.startedAt ?: System.currentTimeMillis(), spentMs = spentMs)
        } else if (spentMs > 0.0) {
            Text(text = ChatWords.duration(spentMs), style = typography.mono(11f), color = palette.inkDim)
        }
        BrandMark(
            vector = PhoneIcons.Chevron,
            size = 11.dp,
            tint = palette.inkDim.copy(alpha = 0.7f),
            modifier = Modifier.rotate(if (open) 90f else 0f),
        )
    }
}
