package com.nodelike.sikemux.chat.composer

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.core.TurnPhase
import com.nodelike.sikemux.core.TurnState
import com.nodelike.sikemux.core.formatAgeShort
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics

private val scopes =
    listOf(
        Trigger.Agents to "Agents",
        Trigger.Skills to "Skills",
        Trigger.Issues to "Issues",
        Trigger.Pulls to "Pull requests",
        Trigger.Files to "Files",
    )

private val menuShape = RoundedCornerShape(SikemuxRadius.row)

// The menu above the composer while its last word starts with `@`, `$`, `+`, `#` or `!`, under the kinds of thing it
// names; a tap on a kind asks for that instead, and a tap on a row writes it into the draft.
@Composable
fun MentionMenu(
    typed: Typed,
    found: MentionRows,
    onScope: (Trigger) -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    Column(
        modifier
            .padding(bottom = 8.dp)
            .fillMaxWidth()
            .clip(menuShape)
            .background(palette.overlay)
            .border(1.dp, palette.border, menuShape),
    ) {
        Row(
            Modifier.horizontalScroll(rememberScrollState()).padding(5.dp),
            horizontalArrangement = Arrangement.spacedBy(2.dp),
        ) {
            scopes.forEach { (trigger, label) ->
                ScopeTab(trigger, label, on = trigger == typed.trigger) { onScope(trigger) }
            }
        }
        Box(Modifier.fillMaxWidth().height(1.dp).background(palette.border))
        if (found.rows.isEmpty()) {
            Box(
                Modifier.fillMaxWidth().heightIn(min = 44.dp).padding(horizontal = 14.dp),
                contentAlignment = Alignment.CenterStart,
            ) {
                val empty = found.empty
                if (empty != null) {
                    Text(empty, style = SikemuxTheme.typography.ui(13f), color = palette.tertiary)
                } else {
                    CircularProgressIndicator(Modifier.size(14.dp), color = palette.tertiary, strokeWidth = 1.5.dp)
                }
            }
        } else {
            LazyColumn(Modifier.heightIn(max = 232.dp).padding(vertical = 3.dp)) {
                items(
                    items = found.rows,
                    key = { it.id },
                    contentType = { if (it.group != null) "grouped" else "row" },
                ) { row -> MentionRowView(row) }
            }
        }
    }
}

@Composable
private fun ScopeTab(
    trigger: Trigger,
    label: String,
    on: Boolean,
    onPick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    Row(
        Modifier
            .height(30.dp)
            .clip(RoundedCornerShape(8.dp))
            .background(if (on) palette.active else Color.Transparent)
            .clickable(role = Role.Tab) {
                if (on) return@clickable
                Haptics.tabSwitch()
                onPick()
            }.semantics { selected = on }
            .padding(horizontal = 9.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(5.dp),
    ) {
        Text(
            trigger.mark.toString(),
            style = SikemuxTheme.typography.mono(12.5f),
            color = if (on) palette.accent else palette.inkFaint,
        )
        Text(
            label,
            style = SikemuxTheme.typography.ui(12.5f, FontWeight.Medium),
            color = if (on) palette.ink else palette.tertiary,
        )
    }
}

@Composable
private fun MentionRowView(row: MentionRow) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    row.group?.let { group ->
        Text(
            group.uppercase(),
            style = typography.ui(10.5f, FontWeight.SemiBold).copy(letterSpacing = 0.9.sp),
            color = palette.inkFaint,
            modifier = Modifier.padding(start = 14.dp, end = 14.dp, top = 9.dp, bottom = 3.dp),
        )
    }
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    Row(
        Modifier
            .padding(horizontal = 3.dp)
            .fillMaxWidth()
            .heightIn(min = 44.dp)
            .clip(RoundedCornerShape(SikemuxRadius.rowPress))
            .background(if (pressed) palette.active else Color.Transparent)
            .clickable(interactionSource = interaction, indication = null, role = Role.Button) {
                Haptics.select()
                row.take()
            }.semantics { contentDescription = listOfNotNull(row.title, row.detail).joinToString(", ") }
            .padding(horizontal = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Box(Modifier.width(18.dp), contentAlignment = Alignment.Center) { RowMark(row.mark) }
        Text(
            row.title,
            style = if (row.plain) typography.ui(13f) else typography.mono(13f),
            color = if (row.plain) palette.ink else palette.accent,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        Text(
            row.detail.orEmpty(),
            style = typography.ui(13f),
            color = palette.tertiary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        row.aside?.let { Text(it, style = typography.ui(12f), color = palette.inkFaint, maxLines = 1) }
        row.turn?.let { MentionTurnMark(it) }
    }
}

@Composable
private fun MentionTurnMark(turn: TurnState) {
    if (turn.seen == true) return
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val time =
        if (turn.state == TurnPhase.NEEDS_YOU) {
            turn.call?.let { formatAgeShort(it.waitingSince) }
        } else {
            null
        }
    Row(
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (time != null) {
            Text(text = time, style = typography.ui(11f), color = palette.warn, maxLines = 1)
        }
        Box(Modifier.size(14.dp), contentAlignment = Alignment.Center) {
            when (turn.state) {
                TurnPhase.WORKING -> Box(Modifier.size(7.dp).clip(CircleShape).background(palette.live))
                TurnPhase.WAITING -> BrandMark(PhoneIcons.Timer, size = 11.dp, tint = palette.cmd)
                TurnPhase.NEEDS_YOU -> Box(Modifier.size(7.dp).clip(CircleShape).background(palette.warn))
                TurnPhase.DONE -> Box(Modifier.size(7.dp).clip(CircleShape).background(palette.accent))
                TurnPhase.FAILED -> Box(Modifier.size(7.dp).clip(CircleShape).background(palette.danger))
                TurnPhase.STOPPED ->
                    Box(Modifier.size(7.dp).clip(CircleShape).border(1.5.dp, palette.secondary, CircleShape))
                TurnPhase.UNKNOWN -> Unit
            }
        }
    }
}

@Composable
private fun RowMark(mark: MentionMark) {
    when (mark) {
        is MentionMark.Icon ->
            Icon(
                mark.vector,
                contentDescription = null,
                tint = SikemuxTheme.palette.tertiary,
                modifier = Modifier.size(15.dp),
            )
        is MentionMark.Agent -> BrandMark(providerMark(mark.provider), size = 16.dp, tint = null)
    }
}

private fun providerMark(provider: String): ImageVector =
    when (provider) {
        "claude" -> PhoneIcons.Claude
        "codex" -> PhoneIcons.Codex
        "pi" -> PhoneIcons.Pi
        "opencode" -> PhoneIcons.OpenCode
        "omp" -> PhoneIcons.Omp
        "grok" -> PhoneIcons.Grok
        "muse" -> PhoneIcons.Muse
        "antigravity" -> PhoneIcons.Antigravity
        "hermes" -> PhoneIcons.Hermes
        "gemini" -> PhoneIcons.Gemini
        else -> PhoneIcons.Agent
    }
