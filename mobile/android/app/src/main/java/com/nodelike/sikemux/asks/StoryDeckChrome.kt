package com.nodelike.sikemux.asks

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.waitForUpOrCancellation
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.core.formatAgeShort
import com.nodelike.sikemux.design.AgentInlinePill
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxChip
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import kotlinx.coroutines.launch

@Composable
internal fun StoryDeckProgressBar(
    total: Int,
    currentIndex: Int,
    hasPlaybook: Boolean,
    onOpenPlaybook: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier = modifier.fillMaxWidth(),
    ) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(4.dp),
            modifier = Modifier.weight(1f),
        ) {
            val shownBars = total.coerceIn(1, 10)
            repeat(shownBars) { idx ->
                val fill =
                    when {
                        idx < currentIndex -> palette.accent.copy(alpha = 0.55f)
                        idx == currentIndex -> palette.accent
                        else -> palette.border
                    }
                Box(
                    modifier =
                        Modifier
                            .weight(1f)
                            .height(3.dp)
                            .clip(RoundedCornerShape(percent = 50))
                            .background(fill),
                )
            }
        }
        Text(
            text = "${(currentIndex + 1).coerceAtMost(total)} of $total",
            style = typography.mono(11f),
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
                modifier = Modifier.size(32.dp),
            ) {
                BrandMark(PhoneIcons.Settings, size = 16.dp)
            }
        }
    }
}

@Composable
internal fun StoryDeckMetaRow(
    call: PersonCall,
    crew: AskCrew,
    nowMs: Long,
    canSnooze: Boolean,
    onOpenChat: () -> Unit,
    onSnooze: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val highStakes = StoryDeckRules.isHighStakes(call)
    val kindLabel = StoryDeckRules.kindLabel(call)
    val askerFace = crew.named.firstOrNull { it.id == call.asker.agentId }?.face

    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth(),
    ) {
        AgentInlinePill(
            agentName = call.asker.name,
            mark = { AskerMark(call.asker, size = 14.dp, face = askerFace) },
        )
        Text(text = "·", style = typography.meta, color = palette.tertiary)
        Text(text = formatAgeShort(call.raisedAt, nowMs), style = typography.meta, color = palette.warn)
        Text(
            text = kindLabel,
            style = typography.ui(11.5f, FontWeight.Medium),
            color = if (highStakes) palette.warn else palette.secondary,
            modifier =
                Modifier
                    .clip(RoundedCornerShape(SikemuxRadius.chip))
                    .background(if (highStakes) palette.warn.copy(alpha = 0.14f) else palette.raised)
                    .padding(horizontal = 7.dp, vertical = 2.dp),
        )
        Spacer(modifier = Modifier.weight(1f))
        SikemuxChip(title = CallWords.OPEN_CHAT, onClick = onOpenChat)
        if (canSnooze) {
            IconActionButton(
                onClick = {
                    Haptics.select()
                    onSnooze()
                },
                contentDescription = "Snooze ask",
                tint = palette.secondary,
                modifier = Modifier.size(34.dp),
            ) {
                BrandMark(PhoneIcons.Clock, size = 17.dp)
            }
        }
    }
}

@Composable
internal fun StoryPrimaryActionButton(
    label: String,
    holdRequired: Boolean,
    enabled: Boolean,
    onCommit: () -> Unit,
    onReleasedEarly: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val shape = RoundedCornerShape(SikemuxRadius.control)
    val progress = remember { Animatable(0f) }
    val scope = rememberCoroutineScope()

    if (!holdRequired) {
        Box(
            contentAlignment = Alignment.Center,
            modifier =
                modifier
                    .fillMaxWidth()
                    .heightIn(min = 46.dp)
                    .alpha(if (enabled) 1f else 0.45f)
                    .clip(shape)
                    .background(palette.accent)
                    .clickable(enabled = enabled, role = Role.Button, onClick = onCommit)
                    .padding(horizontal = SikemuxSpace.s4, vertical = SikemuxSpace.s2h),
        ) {
            Text(
                text = label,
                style = typography.ui(15f, FontWeight.SemiBold),
                color = palette.ground,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        return
    }

    Box(
        contentAlignment = Alignment.Center,
        modifier =
            modifier
                .fillMaxWidth()
                .height(48.dp)
                .alpha(if (enabled) 1f else 0.45f)
                .clip(shape)
                .background(palette.warn.copy(alpha = 0.18f))
                .border(1.dp, palette.warn.copy(alpha = 0.65f), shape)
                .pointerInput(enabled, label) {
                    if (!enabled) return@pointerInput
                    awaitEachGesture {
                        awaitFirstDown(requireUnconsumed = false)
                        Haptics.select()
                        var completed = false
                        val fillJob =
                            scope.launch {
                                progress.snapTo(0f)
                                progress.animateTo(
                                    targetValue = 1f,
                                    animationSpec =
                                        tween(
                                            StoryDeckRules.HOLD_CONFIRM_MS.toInt(),
                                            easing = LinearEasing,
                                        ),
                                )
                                completed = true
                                Haptics.askApprove()
                                onCommit()
                            }
                        waitForUpOrCancellation()
                        if (!completed) {
                            fillJob.cancel()
                            scope.launch { progress.snapTo(0f) }
                            Haptics.errorReject()
                            onReleasedEarly()
                        } else {
                            scope.launch { progress.snapTo(0f) }
                        }
                    }
                },
    ) {
        Box(
            modifier =
                Modifier
                    .align(Alignment.CenterStart)
                    .fillMaxHeight()
                    .fillMaxWidth(progress.value)
                    .background(palette.warn),
        )
        Text(
            text = label,
            style = typography.ui(15f, FontWeight.SemiBold),
            color = if (progress.value > 0.55f) palette.ground else palette.ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.padding(horizontal = SikemuxSpace.s4),
        )
    }
}
