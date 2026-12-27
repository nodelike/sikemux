package com.nodelike.sikemux.chat.composer

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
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
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.LinearGradientShader
import androidx.compose.ui.graphics.Shader
import androidx.compose.ui.graphics.ShaderBrush
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.core.CatalogAgent
import com.nodelike.sikemux.core.ConfigPicker
import com.nodelike.sikemux.core.PermissionMode
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxPalette
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

// The three ways an agent can be let to act, named and explained as the Mac's menu does.
internal enum class PermissionChoice(
    val mode: PermissionMode,
    val title: String,
    val about: String,
    val icon: ImageVector,
) {
    Safe(PermissionMode.WORKSPACE_WRITE, "Safe", "Asks before it acts", PhoneIcons.Shield),
    Auto(PermissionMode.AUTO, "Auto", "Asks only what's risky", PhoneIcons.ShieldBolt),
    Yolo(PermissionMode.BYPASS, "YOLO", "Never asks", PhoneIcons.BoltFill),
    ;

    companion object {
        // A mode this build does not know reads as the careful one.
        fun of(mode: PermissionMode?): PermissionChoice = entries.firstOrNull { it.mode == mode } ?: Safe

        fun offered(agent: CatalogAgent?): List<PermissionChoice> =
            entries.filter {
                when (it) {
                    Safe -> true
                    Auto -> agent?.auto == true
                    Yolo -> agent?.bypass ?: true
                }
            }
    }
}

// Safe, Auto or YOLO. A tap lists the modes `agent` can run in, and under them the agent's own ways of working.
@Composable
fun PermissionChip(
    mode: PermissionMode?,
    agent: CatalogAgent?,
    locked: Boolean,
    onPick: (PermissionMode) -> Unit,
    modifier: Modifier = Modifier,
    work: ConfigPicker? = null,
    onWork: (ConfigPicker, String) -> Unit = { _, _ -> },
) {
    val haptics = LocalHaptics.current
    val palette = SikemuxTheme.palette
    val current = PermissionChoice.of(mode)
    val offered = PermissionChoice.offered(agent)
    var menu by remember { mutableStateOf(false) }
    val opens = offered.size > 1 || work != null
    val press = if (opens) Modifier.pressFill(7.dp) { menu = true } else Modifier
    val working =
        work?.takeIf { it.choices.firstOrNull()?.value != it.current }?.let { picker ->
            picker.choices.firstOrNull { it.value == picker.current }?.label
        }
    Box(modifier) {
        ChipWords(current, working, press)
        DropdownMenu(expanded = menu, onDismissRequest = { menu = false }, containerColor = palette.overlay) {
            offered.forEach { choice ->
                val about = if (locked) "Changes once the turn ends" else choice.about
                MenuChoice(choice.title, about, chosen = choice == current, enabled = !locked) {
                    haptics.select()
                    menu = false
                    if (choice != current) onPick(choice.mode)
                }
            }
            if (work != null) {
                HorizontalDivider(color = palette.border)
                work.choices.forEach { choice ->
                    MenuChoice(choice.label, choice.description, choice.value == work.current) {
                        haptics.select()
                        menu = false
                        onWork(work, choice.value)
                    }
                }
            }
        }
    }
}

@Composable
private fun ChipWords(
    current: PermissionChoice,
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
                .semantics { contentDescription = "Permissions, ${current.title}. ${current.about}" },
    ) {
        Icon(
            current.icon,
            contentDescription = null,
            tint = if (current == PermissionChoice.Safe) palette.inkFaint else palette.accent,
            modifier = Modifier.size(13.dp),
        )
        Text(
            current.title.uppercase(),
            style =
                when (current) {
                    PermissionChoice.Safe -> words.copy(color = palette.inkFaint)
                    PermissionChoice.Auto -> words.copy(color = palette.secondary)
                    PermissionChoice.Yolo -> words.copy(brush = rainbow)
                },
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

// The accent edging a composer whose agent runs without asking, as the Mac's does.
@Composable
internal fun yoloEdge(mode: PermissionMode?): Color? =
    if (mode == PermissionMode.BYPASS) SikemuxTheme.palette.accent.copy(alpha = 0.5f) else null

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
