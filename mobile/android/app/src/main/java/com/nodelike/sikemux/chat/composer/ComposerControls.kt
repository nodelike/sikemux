package com.nodelike.sikemux.chat.composer

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.LinearGradientShader
import androidx.compose.ui.graphics.Shader
import androidx.compose.ui.graphics.ShaderBrush
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.core.ConfigPicker
import com.nodelike.sikemux.core.PermissionMode
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxPalette
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

// The composer's send arrow on its round button, a spinner while what it sends is on its way.
@Composable
fun SendCircle(
    busy: Boolean,
    dim: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    onLongClick: (() -> Unit)? = null,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            modifier
                .size(34.dp)
                .alpha(if (dim) 0.28f else 1f)
                .clip(CircleShape)
                .background(palette.ink)
                .combinedClickable(
                    role = Role.Button,
                    onClickLabel = "Send",
                    onLongClick =
                        onLongClick?.let { long ->
                            {
                                haptics.longPressMenu()
                                long()
                            }
                        },
                    onClick = onClick,
                ).semantics { contentDescription = "Send" },
    ) {
        if (busy) {
            CircularProgressIndicator(color = palette.ground, strokeWidth = 2.dp, modifier = Modifier.size(16.dp))
        } else {
            Icon(PhoneIcons.ArrowUp, contentDescription = null, tint = palette.ground, modifier = Modifier.size(16.dp))
        }
    }
}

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

// The composer's way into the stash, counting what came in since the person last looked.
@Composable
fun StashButton(
    fresh: Int,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    Row(
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            modifier
                .defaultMinSize(minWidth = 32.dp, minHeight = 34.dp)
                .pressFill(7.dp, onClick = onClick)
                .padding(horizontal = 6.dp)
                .semantics { contentDescription = if (fresh > 0) "Stash, $fresh new" else "Stash" },
    ) {
        Icon(
            PhoneIcons.Stash,
            contentDescription = null,
            tint = if (fresh > 0) palette.ink else palette.inkDim,
            modifier = Modifier.size(16.dp),
        )
        if (fresh > 0) {
            Box(
                contentAlignment = Alignment.Center,
                modifier =
                    Modifier
                        .defaultMinSize(minWidth = 17.dp, minHeight = 16.dp)
                        .clip(CircleShape)
                        .background(palette.accent)
                        .padding(horizontal = 5.dp),
            ) {
                Text(
                    if (fresh > 99) "99+" else "$fresh",
                    style = SikemuxTheme.typography.ui(10.5f, FontWeight.SemiBold),
                    color = palette.ground,
                )
            }
        }
    }
}

// YOLO or safe, as the Mac's toggle says it; a tap switches it where the host can. An agent with ways of working of
// its own, such as OpenCode's build and plan, lists them in a menu under the two instead.
@Composable
fun YoloToggle(
    mode: PermissionMode?,
    canSwitch: Boolean,
    locked: Boolean,
    onToggle: (PermissionMode) -> Unit,
    modifier: Modifier = Modifier,
    work: ConfigPicker? = null,
    onWork: ((ConfigPicker, String) -> Unit)? = null,
) {
    val on = mode == PermissionMode.BYPASS
    val haptics = LocalHaptics.current
    val working =
        work?.takeIf { it.choices.firstOrNull()?.value != it.current }?.let { picker ->
            picker.choices.firstOrNull { it.value == picker.current }?.label
        }
    var menu by remember { mutableStateOf(false) }
    val press: Modifier =
        when {
            canSwitch && work != null && onWork != null -> Modifier.pressFill(7.dp) { menu = true }
            canSwitch ->
                Modifier.pressFill(7.dp, enabled = !locked) {
                    haptics.select()
                    onToggle(if (on) PermissionMode.WORKSPACE_WRITE else PermissionMode.BYPASS)
                }
            else -> Modifier
        }
    Box(modifier = modifier) {
        YoloLook(on, working, press.alpha(if (canSwitch && locked && work == null) 0.55f else 1f))
        if (work != null && onWork != null) {
            YoloMenu(menu, on, locked, work, { menu = false }, onToggle, onWork)
        }
    }
}

@Composable
private fun YoloLook(
    on: Boolean,
    working: String?,
    modifier: Modifier,
) {
    val palette = SikemuxTheme.palette
    val words = SikemuxTheme.typography.ui(11f, FontWeight.SemiBold).copy(letterSpacing = 0.9.sp)
    val rainbow = remember(palette) { Rainbow(rainbowColors(palette)) }
    Row(
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            modifier
                .height(34.dp)
                .padding(horizontal = 6.dp)
                .semantics { contentDescription = if (on) "Runs without asking" else "Asks before acting" },
    ) {
        Icon(
            if (on) PhoneIcons.ShieldBolt else PhoneIcons.Shield,
            contentDescription = null,
            tint = if (on) palette.accent else palette.inkFaint,
            modifier = Modifier.size(13.dp),
        )
        Text(
            if (on) "YOLO" else "SAFE",
            style = if (on) words.copy(brush = rainbow) else words.copy(color = palette.inkFaint),
            maxLines = 1,
        )
        if (working != null) {
            Text(
                working.uppercase(),
                style = words,
                color = palette.accent,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.widthIn(max = 64.dp),
            )
        }
    }
}

@Composable
private fun YoloMenu(
    shown: Boolean,
    on: Boolean,
    locked: Boolean,
    work: ConfigPicker,
    onDismiss: () -> Unit,
    onToggle: (PermissionMode) -> Unit,
    onWork: (ConfigPicker, String) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    DropdownMenu(expanded = shown, onDismissRequest = onDismiss, containerColor = palette.overlay) {
        listOf("Safe" to PermissionMode.WORKSPACE_WRITE, "YOLO" to PermissionMode.BYPASS).forEach { (title, mode) ->
            val chosen = (mode == PermissionMode.BYPASS) == on
            MenuChoice(title, if (locked) "Changes once the turn ends" else null, chosen, enabled = !locked) {
                haptics.select()
                onDismiss()
                if (!chosen) onToggle(mode)
            }
        }
        HorizontalDivider(color = palette.border)
        work.choices.forEach { choice ->
            MenuChoice(choice.label, choice.description, choice.value == work.current) {
                haptics.select()
                onDismiss()
                onWork(work, choice.value)
            }
        }
    }
}

@Composable
private fun MenuChoice(
    title: String,
    about: String?,
    chosen: Boolean,
    enabled: Boolean = true,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    DropdownMenuItem(
        enabled = enabled,
        onClick = onClick,
        leadingIcon = {
            Box(Modifier.size(15.dp)) {
                if (chosen) Icon(PhoneIcons.Check, contentDescription = null, tint = palette.accent)
            }
        },
        text = {
            Column {
                Text(title, style = typography.ui(14f), color = palette.ink)
                if (about != null) Text(about, style = typography.ui(12f), color = palette.tertiary)
            }
        },
    )
}

// How strongly the accent edges the composer while YOLO is on, as the Mac's does.
const val YOLO_EDGE_ALPHA = 0.5f

private fun rainbowColors(palette: SikemuxPalette) =
    listOf(palette.accent, palette.cmd, palette.danger, palette.warn, palette.live, palette.accent)

// Runs twice the word's width, as the Mac draws it, so the word shows the first half.
private class Rainbow(
    private val colors: List<Color>,
) : ShaderBrush() {
    override fun createShader(size: Size): Shader =
        LinearGradientShader(Offset.Zero, Offset(size.width * 2, 0f), colors)

    override fun equals(other: Any?): Boolean = other is Rainbow && other.colors == colors

    override fun hashCode(): Int = colors.hashCode()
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
