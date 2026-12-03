package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SectionLabel
import com.nodelike.sikemux.design.ShimmerText
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import kotlinx.coroutines.delay

@Composable
fun LiveStripBar(
    work: LiveWork,
    provider: String,
    onOpen: () -> Unit,
    modifier: Modifier = Modifier,
) {
    if (!work.any) return
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val lines = work.lines
    val pieces = work.pieces
    val worded = lines.isEmpty() && pieces.size <= 3
    var turn by remember { mutableIntStateOf(0) }

    LaunchedEffect(lines.size) {
        if (lines.size <= 1) return@LaunchedEffect
        while (true) {
            delay(3_200L)
            turn += 1
        }
    }

    val shape = RoundedCornerShape(topStart = 12.dp, topEnd = 12.dp)
    val borderColor = palette.border
    Row(
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            modifier
                .fillMaxWidth()
                .padding(horizontal = 14.dp)
                .height(34.dp)
                .clip(shape)
                .background(palette.composer)
                .drawWithCache {
                    val strokePx = 1.dp.toPx()
                    val half = strokePx / 2f
                    val r = 12.dp.toPx() - half
                    val stroke = Stroke(width = strokePx)
                    val borderPath =
                        Path().apply {
                            moveTo(half, size.height)
                            lineTo(half, half + r)
                            arcTo(
                                rect = Rect(half, half, half + 2f * r, half + 2f * r),
                                startAngleDegrees = 180f,
                                sweepAngleDegrees = 90f,
                                forceMoveTo = false,
                            )
                            lineTo(size.width - half - r, half)
                            arcTo(
                                rect = Rect(size.width - half - 2f * r, half, size.width - half, half + 2f * r),
                                startAngleDegrees = 270f,
                                sweepAngleDegrees = 90f,
                                forceMoveTo = false,
                            )
                            lineTo(size.width - half, size.height)
                        }
                    onDrawWithContent {
                        drawContent()
                        drawPath(borderPath, color = borderColor, style = stroke)
                    }
                }
                .clickable {
                    Haptics.tabSwitch()
                    onOpen()
                }
                .padding(start = 12.dp, end = 10.dp),
    ) {
        if (work.working) {
            CircularProgressIndicator(color = palette.accent, strokeWidth = 1.5.dp, modifier = Modifier.size(12.dp))
        }
        if (lines.isNotEmpty()) {
            ShimmerText(
                text = lines[turn % lines.size],
                style = typography.ui(12.5f),
                baseColor = palette.secondary,
                highlightColor = palette.ink,
                modifier = Modifier.weight(1f),
            )
        }
        Row(
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            verticalAlignment = Alignment.CenterVertically,
            modifier = if (lines.isEmpty()) Modifier.weight(1f) else Modifier,
        ) {
            pieces.forEach { piece ->
                val text =
                    when {
                        piece.id == "plan" && worded -> "${piece.word} ${piece.count}"
                        worded -> "${piece.count} ${piece.word}"
                        else -> piece.count
                    }
                Row(
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    PieceIcon(piece.kind, provider)
                    Text(
                        text = text,
                        style = typography.ui(12f, FontWeight.Medium),
                        color = palette.tertiary,
                        maxLines = 1,
                    )
                }
            }
        }
        BrandMark(
            vector = PhoneIcons.Chevron,
            size = 10.dp,
            tint = palette.inkFaint,
            modifier = Modifier.rotate(-90f),
        )
    }
}

@Composable
private fun PieceIcon(
    kind: String,
    provider: String,
) {
    val palette = SikemuxTheme.palette
    when {
        kind.startsWith("task:") ->
            BrandMark(vector = liveTaskIcon(kind.removePrefix("task:")), size = 12.dp, tint = palette.inkDim)
        kind == "subagents" -> AgentMarkIcon(provider = provider, chief = false, sizeDp = 12f)
        kind.startsWith("handoff:") ->
            AgentMarkIcon(provider = kind.removePrefix("handoff:"), chief = false, sizeDp = 12f)
        kind == "guests" -> BrandMark(vector = PhoneIcons.Link, size = 12.dp, tint = palette.inkDim)
        kind == "queued" -> BrandMark(vector = PhoneIcons.Clock, size = 12.dp, tint = palette.inkDim)
        else -> BrandMark(vector = PhoneIcons.Check, size = 12.dp, tint = palette.inkDim)
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun LiveSheetDialog(
    work: LiveWork,
    provider: String,
    steerable: Boolean,
    canAct: Boolean,
    stoppingTasks: Set<String>,
    onDismiss: () -> Unit,
    onDropHandoff: () -> Unit,
    onStopTask: (String) -> Unit,
    onSendGuest: (String) -> Unit,
    onDismissGuest: (String) -> Unit,
    onSteerQueued: (List<String>) -> Unit,
    onDropQueued: (String) -> Unit,
) {
    SikemuxSheet(onDismissRequest = onDismiss) {
        Column(modifier = Modifier.fillMaxWidth().verticalScroll(rememberScrollState())) {
            work.handoff?.let { handoff ->
                val title =
                    if (handoff.forkedFrom == null) "Hands over to $provider" else "Forked from ${handoff.from}"
                SectionLabel(text = "handoff")
                LiveItemRow(
                    title = title,
                    detail = "~${(handoff.tokens + 999L) / 1_000L}k tokens",
                    mark = { AgentMarkIcon(provider = handoff.from, chief = false, sizeDp = 16f) },
                    end = { if (canAct) SmallSheetAction("Leave out", onClick = onDropHandoff) },
                )
            }
            LiveSubagentsSection(work.subagents, provider, canAct, stoppingTasks, onStopTask)
            LiveTasksSection(work.tasks, canAct, stoppingTasks, onStopTask)
            LiveGuestsSection(work.guests, canAct, onSendGuest, onDismissGuest)
            LiveQueuedSection(work.queued, work.mail, steerable, onSteerQueued, onDropQueued)
            LivePlanSection(work.plan)
        }
    }
}
