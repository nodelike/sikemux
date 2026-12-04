package com.nodelike.sikemux.settings

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.OutboundBudgetRule
import com.nodelike.sikemux.core.OutboundScope
import com.nodelike.sikemux.core.PlaybookGraduationCandidate
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxChip
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun DecisionDecksRow(
    windows: List<Long>,
    queued: Long,
    onToggleWindow: (Long) -> Unit,
    onReleaseDeck: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Column(
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier = Modifier.fillMaxWidth().padding(SikemuxSpace.s3),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.fillMaxWidth()) {
            Text(text = "Decision decks", style = typography.ui(15f, FontWeight.Medium), color = palette.ink)
            Spacer(modifier = Modifier.weight(1f))
            if (queued > 0) {
                SikemuxChip(title = "Release $queued now", primary = true, onClick = onReleaseDeck)
            }
        }
        FlowRow(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
            verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s1),
        ) {
            listOf(9 * 60L, 14 * 60L, 18 * 60L).forEach { minutes ->
                val active = minutes in windows
                Text(
                    text = formatMinutesOfDay(minutes),
                    style = typography.mono(12f),
                    color = if (active) palette.accent else palette.secondary,
                    modifier =
                        Modifier
                            .clip(RoundedCornerShape(SikemuxRadius.chip))
                            .background(if (active) palette.accentSoft else palette.raised)
                            .border(
                                1.dp,
                                if (active) palette.accent else palette.border,
                                RoundedCornerShape(SikemuxRadius.chip),
                            ).clickable(role = Role.Button) { onToggleWindow(minutes) }
                            .padding(horizontal = SikemuxSpace.s2h, vertical = SikemuxSpace.s1),
                )
            }
        }
    }
}

@Composable
internal fun DailyCapRow(
    cap: Long,
    today: Long,
    onChange: (Long) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier = Modifier.fillMaxWidth().padding(SikemuxSpace.s3),
    ) {
        Column(modifier = Modifier.weight(1f)) {
            Text(text = "Daily taste cap", style = typography.ui(15f, FontWeight.Medium), color = palette.ink)
            Text(text = "$today of $cap today", style = typography.meta, color = palette.tertiary)
        }
        SikemuxChip(title = "-", onClick = { if (cap > 2) onChange(cap - 2) })
        Text(text = cap.toString(), style = typography.mono(13.5f), color = palette.ink)
        SikemuxChip(title = "+", onClick = { if (cap < 60) onChange(cap + 2) })
    }
}

@Composable
internal fun OutboundRuleRow(rule: OutboundBudgetRule) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
        modifier = Modifier.fillMaxWidth().padding(SikemuxSpace.s3),
    ) {
        BrandMark(vector = outboundIcon(rule), size = 18.dp, tint = palette.secondary)
        Column(modifier = Modifier.weight(1f)) {
            Text(
                text = rule.targetPattern,
                style = typography.ui(14.5f, FontWeight.Medium),
                color = palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                text = "Max ${rule.maxSends} per ${formatWindowSecs(rule.windowSecs)}",
                style = typography.meta,
                color = palette.tertiary,
            )
        }
    }
}

@Composable
internal fun GraduationCandidateRow(
    candidate: PlaybookGraduationCandidate,
    onApprove: () -> Unit,
    onDismiss: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Column(
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier = Modifier.fillMaxWidth().padding(SikemuxSpace.s3),
    ) {
        Text(text = candidate.proposedRule, style = typography.ui(14.5f, FontWeight.Medium), color = palette.ink)
        Text(
            text = "Matched ${candidate.matches} of ${candidate.total} picks (${candidate.matchPct}%)",
            style = typography.meta,
            color = palette.tertiary,
        )
        Row(horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2)) {
            SikemuxChip(title = "Approve rule", primary = true, onClick = onApprove)
            SikemuxChip(title = "Dismiss", onClick = onDismiss)
        }
    }
}

private fun outboundIcon(rule: OutboundBudgetRule): ImageVector {
    val target = rule.targetPattern.lowercase()
    return when {
        "github" in target -> PhoneIcons.Github
        "slack" in target -> PhoneIcons.Slack
        "linear" in target -> PhoneIcons.Linear
        "jira" in target -> PhoneIcons.Jira
        "mail" in target || "email" in target -> PhoneIcons.Mail
        rule.scope == OutboundScope.RELEASE -> PhoneIcons.Rocket
        rule.scope == OutboundScope.CHANNEL -> PhoneIcons.Message
        else -> PhoneIcons.Mail
    }
}

internal fun formatMinutesOfDay(minutes: Long): String {
    val h = (minutes / 60).coerceIn(0, 23)
    val m = (minutes % 60).coerceIn(0, 59)
    return "%02d:%02d".format(h, m)
}

private fun formatWindowSecs(secs: Long): String =
    when {
        secs >= 86_400L -> "${secs / 86_400L}d"
        secs >= 3_600L -> "${secs / 3_600L}h"
        else -> "${(secs / 60L).coerceAtLeast(1L)}m"
    }
