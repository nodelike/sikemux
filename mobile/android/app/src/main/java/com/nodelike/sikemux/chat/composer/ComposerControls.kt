package com.nodelike.sikemux.chat.composer

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import com.nodelike.sikemux.voice.VoiceGlyph

// The composer's send arrow on its round button, a spinner while what it sends is on its way.
@Composable
fun SendCircle(
    busy: Boolean,
    dim: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    talks: Boolean = false,
    onCall: Boolean = false,
    onLongClick: (() -> Unit)? = null,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val label = if (talks) "Talk live" else "Send"
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            modifier
                .size(34.dp)
                .alpha(if (dim) 0.28f else 1f)
                .clip(CircleShape)
                .background(if (talks && onCall) palette.live else palette.ink)
                .combinedClickable(
                    role = Role.Button,
                    onClickLabel = label,
                    onLongClick =
                        onLongClick?.let { long ->
                            {
                                haptics.longPressMenu()
                                long()
                            }
                        },
                    onClick = onClick,
                ).semantics { contentDescription = label },
    ) {
        if (busy) {
            CircularProgressIndicator(color = palette.ground, strokeWidth = 2.dp, modifier = Modifier.size(16.dp))
        } else {
            SendOrTalkGlyph(talks = talks, ink = palette.ground)
        }
    }
}

// The bars of a call turn into the arrow once there is something to send.
@Composable
private fun SendOrTalkGlyph(
    talks: Boolean,
    ink: Color,
) {
    val send by animateFloatAsState(
        targetValue = if (talks) 0f else 1f,
        animationSpec = if (SikemuxTheme.reducedMotion) snap() else tween(GLYPH_TURNS_MS),
        label = "sendOrTalk",
    )
    VoiceGlyph(ink = ink, modifier = Modifier.turned(1f - send, by = 90f))
    Icon(
        PhoneIcons.ArrowUp,
        contentDescription = null,
        tint = ink,
        modifier = Modifier.size(16.dp).turned(send, by = -90f),
    )
}

private fun Modifier.turned(
    shown: Float,
    by: Float,
): Modifier =
    graphicsLayer {
        alpha = shown
        scaleX = 0.4f + 0.6f * shown
        scaleY = scaleX
        rotationZ = (1f - shown) * by
    }

private const val GLYPH_TURNS_MS = 180

@Composable
fun StopButton(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
) {
    val palette = SikemuxTheme.palette
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            modifier
                .size(34.dp)
                .alpha(if (enabled) 1f else 0.5f)
                .clip(CircleShape)
                .background(palette.ink)
                .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
                .semantics { contentDescription = "Stop" },
    ) {
        Box(Modifier.size(10.dp).clip(RoundedCornerShape(2.dp)).background(palette.ground))
    }
}

// The model and its effort in one chip, as on the Mac, such as "Opus 5.5 · ◔ High"; the model's name shortens with
// ellipsis when tight. With neither said yet it names the agent.
@Composable
fun ModelChip(
    provider: String,
    agentLabel: String,
    model: String?,
    effort: String?,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val style = SikemuxTheme.typography.ui(12.5f)
    val named = model ?: agentLabel.takeIf { effort == null }
    val spoken = listOfNotNull(named?.let { "Model, $it" }, effort?.let { "Effort, $it" }).joinToString(", ")
    BoxWithConstraints(modifier = modifier.widthIn(max = 260.dp)) {
        val avail = maxWidth.value
        val modelNeed = if (named != null) named.length * 7.2f + 46f else 28f
        val shownEffort = effort?.takeIf { named == null || avail >= modelNeed + 26f }
        val showEffortWord =
            shownEffort != null &&
                (named == null || avail >= modelNeed + 30f + shownEffort.length * 7.0f)
        Row(
            horizontalArrangement = Arrangement.spacedBy(4.dp),
            verticalAlignment = Alignment.CenterVertically,
            modifier =
                Modifier
                    .height(34.dp)
                    .pressFill(7.dp, onClick = onClick)
                    .padding(horizontal = 6.dp)
                    .semantics { contentDescription = spoken },
        ) {
            if (named != null) {
                AgentMark(provider)
                Text(
                    named,
                    style = style,
                    color = palette.accent,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f, fill = false),
                )
            }
            if (shownEffort != null) {
                if (named != null) Text("·", style = style, color = palette.inkFaint)
                Icon(PhoneIcons.Gauge, null, tint = palette.inkDim, modifier = Modifier.size(13.dp))
                if (showEffortWord) {
                    Text(shownEffort, style = style, color = palette.inkDim, maxLines = 1)
                }
            }
            Icon(
                PhoneIcons.Chevron,
                contentDescription = null,
                tint = if (named != null) palette.accent else palette.inkDim,
                modifier = Modifier.size(10.dp).rotate(90f).alpha(0.6f),
            )
        }
    }
}

// The composer's small controls light the active fill while held.
@Composable
internal fun Modifier.pressFill(
    radius: Dp,
    enabled: Boolean = true,
    onClick: () -> Unit,
): Modifier {
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val shape = RoundedCornerShape(radius)
    return clip(shape)
        .background(if (pressed) SikemuxTheme.palette.active else Color.Transparent, shape)
        .clickable(
            enabled = enabled,
            role = Role.Button,
            interactionSource = interaction,
            indication = null,
            onClick = onClick,
        )
}
