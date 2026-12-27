package com.nodelike.sikemux.home

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

private val TREE_SPINE_OFFSET = 18.dp
private val TREE_INDENT = 22.dp
private val TREE_BRANCH_LENGTH = 8.dp
private val TREE_CORNER_RADIUS = 4.dp
private val TREE_DROP_CLEARANCE = 12.dp
private val TREE_OVERLAP = 0.5.dp

@Composable
fun TreeLines(
    modifier: Modifier = Modifier,
    depth: Int = 0,
    lines: List<TreeLineKind> = emptyList(),
    open: Boolean = false,
    content: @Composable () -> Unit,
) {
    val palette = SikemuxTheme.palette
    Box(modifier = modifier) {
        if (lines.isNotEmpty() || open) {
            Canvas(modifier = Modifier.matchParentSize()) {
                drawTreeConnectors(
                    depth = depth,
                    lines = lines,
                    open = open,
                    spineColor = palette.treeSpine,
                    tickColor = palette.treeTick,
                )
            }
        }
        Box(modifier = if (depth > 0) Modifier.padding(start = TREE_INDENT * depth) else Modifier) {
            content()
        }
    }
}

private fun DrawScope.drawTreeConnectors(
    depth: Int,
    lines: List<TreeLineKind>,
    open: Boolean,
    spineColor: Color,
    tickColor: Color,
) {
    val strokePx = 1.dp.toPx()
    val spineStartPx = TREE_SPINE_OFFSET.toPx()
    val indentPx = TREE_INDENT.toPx()
    val branchPx = TREE_BRANCH_LENGTH.toPx()
    val cornerPx = TREE_CORNER_RADIUS.toPx()
    val overlapPx = TREE_OVERLAP.toPx()
    val midY = size.height / 2f

    lines.forEachIndexed { level, kind ->
        val x = spineStartPx + indentPx * level
        when (kind) {
            TreeLineKind.Blank -> Unit
            TreeLineKind.Through -> {
                drawLine(
                    color = spineColor,
                    start = Offset(x, -overlapPx),
                    end = Offset(x, size.height + overlapPx),
                    strokeWidth = strokePx,
                )
            }
            TreeLineKind.Tick -> {
                drawLine(
                    color = spineColor,
                    start = Offset(x, -overlapPx),
                    end = Offset(x, size.height + overlapPx),
                    strokeWidth = strokePx,
                )
                drawLine(
                    color = tickColor,
                    start = Offset(x, midY),
                    end = Offset(x + branchPx, midY),
                    strokeWidth = strokePx,
                    cap = StrokeCap.Round,
                )
            }
            TreeLineKind.Corner -> {
                val radius = minOf(cornerPx, branchPx, midY)
                val path =
                    Path().apply {
                        moveTo(x, -overlapPx)
                        lineTo(x, midY - radius)
                        arcTo(
                            rect = Rect(x, midY - radius * 2f, x + radius * 2f, midY),
                            startAngleDegrees = 180f,
                            sweepAngleDegrees = -90f,
                            forceMoveTo = false,
                        )
                        lineTo(x + branchPx, midY)
                    }
                drawPath(
                    path = path,
                    color = tickColor,
                    style = Stroke(width = strokePx, cap = StrokeCap.Round),
                )
            }
        }
    }

    if (open) {
        val dropX = spineStartPx + indentPx * depth
        val dropStart = midY + TREE_DROP_CLEARANCE.toPx()
        val dropEnd = size.height + overlapPx
        if (dropEnd > dropStart) {
            drawLine(
                color = spineColor,
                start = Offset(dropX, dropStart),
                end = Offset(dropX, dropEnd),
                strokeWidth = strokePx,
            )
        }
    }
}

@Composable
fun TreeFoldButton(
    count: Int,
    open: Boolean,
    onToggle: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val reduced = SikemuxTheme.reducedMotion
    val haptics = LocalHaptics.current
    val rotation by animateFloatAsState(
        targetValue = if (open) 90f else 0f,
        animationSpec = SikemuxMotion.snappy(reduced),
        label = "treeFoldChevron",
    )

    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            modifier
                .defaultMinSize(minHeight = 36.dp)
                .clip(RoundedCornerShape(8.dp))
                .clickable(
                    role = Role.Button,
                    interactionSource = remember { MutableInteractionSource() },
                    indication = null,
                    onClick = {
                        haptics.treeFold(opening = !open)
                        onToggle()
                    },
                )
                .padding(start = SikemuxSpace.s1h, end = SikemuxSpace.s1)
                .semantics {
                    contentDescription = if (open) "Collapse $count agents" else "Expand $count agents"
                },
    ) {
        if (!open) {
            Text(
                text = "+$count",
                style = typography.ui(11f, FontWeight.Medium).copy(fontFeatureSettings = "tnum"),
                color = palette.tertiary,
                modifier =
                    Modifier
                        .clip(RoundedCornerShape(8.dp))
                        .background(palette.active)
                        .padding(horizontal = 5.dp, vertical = 1.dp),
            )
        }
        BrandMark(
            vector = PhoneIcons.Chevron,
            size = 12.dp,
            tint = palette.tertiary,
            modifier = Modifier.rotate(rotation),
        )
    }
}
