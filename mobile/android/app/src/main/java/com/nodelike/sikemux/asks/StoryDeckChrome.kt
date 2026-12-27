package com.nodelike.sikemux.asks

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.core.ProjectPlace
import com.nodelike.sikemux.core.formatAgeShort
import com.nodelike.sikemux.design.AgentInlinePill
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxChip
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import com.nodelike.sikemux.home.PlaceLabel

@Composable
internal fun StoryDeckProgressBar(
    total: Int,
    currentIndex: Int,
    hasPlaybook: Boolean,
    onOpenPlaybook: () -> Unit,
    onBack: (() -> Unit)? = null,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier = modifier.fillMaxWidth().heightIn(min = 42.dp),
    ) {
        if (onBack != null) {
            IconActionButton(
                onClick = {
                    Haptics.tabSwitch()
                    onBack()
                },
                contentDescription = CallWords.BACK,
                tint = palette.ink,
                modifier = Modifier.size(38.dp),
            ) {
                BrandMark(PhoneIcons.Back, size = 19.dp)
            }
        }
        Row(
            horizontalArrangement = Arrangement.spacedBy(2.dp),
            modifier = Modifier.weight(1f),
        ) {
            val shownBars = total.coerceIn(1, 10)
            repeat(shownBars) { idx ->
                val fill =
                    when {
                        idx < currentIndex -> palette.tertiary
                        idx == currentIndex -> palette.accent
                        else -> palette.borderStrong
                    }
                Box(
                    modifier =
                        Modifier
                            .weight(1f)
                            .height(2.dp)
                            .background(fill),
                )
            }
        }
        Text(
            text = "${(currentIndex + 1).coerceAtMost(total)} of $total",
            style = typography.mono(11.5f),
            color = palette.tertiary,
        )
        if (hasPlaybook) {
            IconActionButton(
                onClick = {
                    Haptics.tabSwitch()
                    onOpenPlaybook()
                },
                contentDescription = "Attention and Playbook",
                tint = palette.secondary,
                modifier = Modifier.size(34.dp),
            ) {
                BrandMark(PhoneIcons.Settings, size = 16.dp)
            }
        }
    }
}

@Composable
internal fun StoryDeckEmptyTopBar(
    hasPlaybook: Boolean,
    onOpenPlaybook: () -> Unit,
    onBack: (() -> Unit)?,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1),
        modifier = modifier.fillMaxWidth().heightIn(min = 42.dp),
    ) {
        if (onBack != null) {
            IconActionButton(
                onClick = {
                    Haptics.tabSwitch()
                    onBack()
                },
                contentDescription = CallWords.BACK,
                tint = palette.ink,
                modifier = Modifier.size(38.dp),
            ) {
                BrandMark(PhoneIcons.Back, size = 19.dp)
            }
        }
        Text(
            text = CallWords.TAB_TITLE,
            style = typography.ui(16f, FontWeight.SemiBold),
            color = palette.ink,
            modifier = Modifier.weight(1f),
        )
        if (hasPlaybook) {
            IconActionButton(
                onClick = {
                    Haptics.tabSwitch()
                    onOpenPlaybook()
                },
                contentDescription = "Attention and Playbook",
                tint = palette.secondary,
                modifier = Modifier.size(34.dp),
            ) {
                BrandMark(PhoneIcons.Settings, size = 16.dp)
            }
        }
    }
}

@Composable
internal fun StoryDeckMetaRow(
    call: PersonCall,
    place: ProjectPlace?,
    crew: AskCrew,
    nowMs: Long,
    canSnooze: Boolean,
    onOpenChat: () -> Unit,
    onSnooze: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val hasAgent = CallWords.hasAskerAgent(call)
    val askerFace = if (hasAgent) crew.named.firstOrNull { it.id == call.asker.agentId }?.face else null

    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth(),
    ) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.weight(1f),
        ) {
            if (hasAgent) {
                AgentInlinePill(
                    agentName = call.asker.name,
                    mark = { AskerMark(call.asker, size = 14.dp, face = askerFace) },
                )
            } else {
                TeammateInlinePill(name = CallWords.askerLabel(call))
            }
            if (hasAgent && place != null) {
                PlaceLabel(
                    place = place,
                    style = typography.meta,
                    color = palette.secondary,
                    modifier = Modifier.weight(1f, fill = false),
                )
            }
            Text(
                text = formatAgeShort(call.raisedAt, nowMs),
                style = typography.meta,
                color = palette.warn,
                maxLines = 1,
            )
        }
        if (hasAgent) {
            SikemuxChip(title = CallWords.OPEN_CHAT, quiet = true, onClick = onOpenChat)
        }
        if (canSnooze) {
            IconActionButton(
                onClick = {
                    Haptics.select()
                    onSnooze()
                },
                contentDescription = "Snooze ask",
                tint = palette.secondary,
                modifier = Modifier.size(30.dp),
            ) {
                BrandMark(PhoneIcons.Clock, size = 16.dp)
            }
        }
    }
}

@Composable
internal fun StoryPrimaryActionButton(
    label: String,
    enabled: Boolean,
    onCommit: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            modifier
                .fillMaxWidth()
                .heightIn(min = 48.dp)
                .alpha(if (enabled) 1f else 0.45f)
                .clip(RoundedCornerShape(14.dp))
                .background(palette.accent)
                .clickable(enabled = enabled, role = Role.Button, onClick = onCommit)
                .padding(horizontal = SikemuxSpace.s4, vertical = SikemuxSpace.s2h),
    ) {
        Text(
            text = label,
            style = typography.ui(15.5f, FontWeight.SemiBold),
            color = palette.ground,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}
