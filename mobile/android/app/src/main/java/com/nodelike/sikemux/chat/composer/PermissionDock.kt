package com.nodelike.sikemux.chat.composer

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.DiffSummary
import com.nodelike.sikemux.core.PermissionAsk
import com.nodelike.sikemux.core.PermissionKind
import com.nodelike.sikemux.core.ToolAction
import com.nodelike.sikemux.core.ToolCall
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

@Immutable
data class DockAct(
    val id: String,
    val label: String,
    val go: Boolean = false,
    val quiet: Boolean = false,
    val wide: Boolean = false,
    val onPress: () -> Unit,
)

@Immutable
data class DockPager(
    val index: Int,
    val count: Int,
    val onPage: (Int) -> Unit,
)

// Sits above the composer until it is answered: a title, the exact command and the answers, with a pager when more
// than one waits. Wide answers take a row of their own above the rest.
@Composable
fun Dock(
    title: String,
    detail: String,
    command: String,
    run: Boolean,
    acts: List<DockAct>,
    busy: Boolean,
    modifier: Modifier = Modifier,
    pager: DockPager? = null,
    diff: DiffSummary? = null,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val shape = RoundedCornerShape(16.dp)
    Column(
        modifier =
            modifier
                .padding(bottom = 8.dp)
                .fillMaxWidth()
                .clip(shape)
                .background(palette.overlay)
                .border(1.dp, palette.borderStrong, shape)
                .padding(12.dp),
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.Top) {
            Icon(PhoneIcons.ShieldBolt, contentDescription = null, tint = palette.ink, modifier = Modifier.size(16.dp))
            Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(1.dp)) {
                Text(title, style = typography.ui(15f, FontWeight.SemiBold), color = palette.ink)
                Text(detail, style = typography.ui(12.5f), color = palette.tertiary)
            }
            if (pager != null && pager.count > 1) DockPages(pager)
        }
        DockCommand(command, run, diff)
        acts.filter { it.wide }.forEach { act ->
            Row(modifier = Modifier.padding(top = 10.dp)) { DockButton(act, busy) }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.padding(top = 10.dp)) {
            acts.filterNot { it.wide }.forEach { DockButton(it, busy) }
        }
    }
}

@Composable
private fun DockCommand(
    command: String,
    run: Boolean,
    diff: DiffSummary?,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val shape = RoundedCornerShape(10.dp)
    Box(
        modifier =
            Modifier
                .padding(top = 10.dp)
                .fillMaxWidth()
                .heightIn(max = 150.dp)
                .clip(shape)
                .background(palette.sunken)
                .border(1.dp, palette.border, shape)
                .verticalScroll(rememberScrollState())
                .padding(vertical = 9.dp, horizontal = 11.dp),
    ) {
        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
            SelectionContainer {
                Text(
                    buildAnnotatedString {
                        if (run) withStyle(SpanStyle(color = palette.toolRun)) { append("$ ") }
                        withStyle(SpanStyle(color = palette.ink)) { append(command) }
                    },
                    style = typography.mono(12.5f),
                )
            }
            if (diff != null) {
                Text(
                    buildAnnotatedString {
                        withStyle(SpanStyle(color = palette.gitAdded)) { append("+${diff.adds}") }
                        append(" ")
                        withStyle(SpanStyle(color = palette.gitDeleted)) { append("−${diff.dels}") }
                    },
                    style = typography.mono(12.5f),
                )
            }
        }
    }
}

@Composable
private fun RowScope.DockButton(
    act: DockAct,
    busy: Boolean,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val shape = RoundedCornerShape(10.dp)
    val ink =
        when {
            act.go -> palette.ground
            act.quiet -> palette.secondary
            else -> palette.ink
        }
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            Modifier
                .weight(1f)
                .defaultMinSize(minHeight = 38.dp)
                .alpha(
                    when {
                        busy -> 0.5f
                        pressed -> 0.7f
                        else -> 1f
                    },
                ).clip(shape)
                .background(if (act.go) palette.ink else Color.Transparent)
                .border(1.dp, if (act.go) palette.ink else palette.borderStrong, shape)
                .clickable(
                    enabled = !busy,
                    role = Role.Button,
                    interactionSource = interaction,
                    indication = null,
                    onClick = act.onPress,
                ).padding(horizontal = 6.dp),
    ) {
        Text(
            act.label,
            style = typography.ui(14f, if (act.go) FontWeight.SemiBold else FontWeight.Medium),
            color = ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
private fun DockPages(pager: DockPager) {
    val palette = SikemuxTheme.palette
    Row(horizontalArrangement = Arrangement.spacedBy(2.dp), verticalAlignment = Alignment.CenterVertically) {
        PageButton(flipped = true, enabled = pager.index > 0, label = "Previous request") {
            pager.onPage(pager.index - 1)
        }
        Text(
            "${pager.index + 1} of ${pager.count}",
            style = SikemuxTheme.typography.ui(12f),
            color = palette.tertiary,
            modifier = Modifier.semantics { contentDescription = "Request ${pager.index + 1} of ${pager.count}" },
        )
        PageButton(flipped = false, enabled = pager.index < pager.count - 1, label = "Next request") {
            pager.onPage(pager.index + 1)
        }
    }
}

@Composable
private fun PageButton(
    flipped: Boolean,
    enabled: Boolean,
    label: String,
    onClick: () -> Unit,
) {
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            Modifier
                .size(26.dp)
                .alpha(if (enabled) 1f else 0.3f)
                .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
                .semantics { contentDescription = label },
    ) {
        Icon(
            PhoneIcons.Chevron,
            contentDescription = null,
            tint = SikemuxTheme.palette.secondary,
            modifier = Modifier.size(12.dp).rotate(if (flipped) 180f else 0f),
        )
    }
}

// A chat agent's permission requests, with the agent's own options, and Cancel when none of them says no.
@Composable
fun PermissionDock(
    requests: List<PermissionAsk>,
    agentLabel: String,
    answering: Set<String>,
    onAnswer: (requestId: String, optionId: String?) -> Unit,
    modifier: Modifier = Modifier,
) {
    if (requests.isEmpty()) return
    val haptics = LocalHaptics.current
    var page by rememberSaveable { mutableIntStateOf(0) }
    val index = page.coerceAtMost(requests.size - 1)
    val request = requests[index]
    val rejects = request.options.filter { it.kind.rejects }
    val always = request.options.filter { it.kind == PermissionKind.ALLOW_ALWAYS }
    val once = request.options.filter { it.kind == PermissionKind.ALLOW_ONCE }
    val cancel = if (rejects.isEmpty()) listOf(PermissionAnswer(null, "Cancel", quiet = true)) else emptyList()
    val primary = (once.firstOrNull() ?: always.firstOrNull())?.optionId
    val answers =
        cancel + (rejects + always + once).map { PermissionAnswer(it.optionId, it.name, quiet = it.kind.rejects) }
    Dock(
        title = PermissionWords.title(request.toolCall),
        detail = "$agentLabel needs permission to continue",
        command = PermissionWords.asked(request.toolCall),
        run = PermissionWords.kind(request.toolCall) == "run",
        diff = request.diff,
        pager = DockPager(index, requests.size) { page = it },
        busy = request.requestId in answering,
        modifier = modifier,
        acts =
            answers.map { answer ->
                DockAct(
                    id = answer.optionId ?: answer.label,
                    label = answer.label,
                    go = answer.optionId != null && answer.optionId == primary,
                    quiet = answer.quiet,
                    onPress = {
                        if (answer.quiet) haptics.askDeny() else haptics.askApprove()
                        onAnswer(request.requestId, answer.optionId)
                    },
                )
            },
    )
}

private data class PermissionAnswer(
    val optionId: String?,
    val label: String,
    val quiet: Boolean,
)

internal val PermissionKind.rejects: Boolean
    get() = this == PermissionKind.REJECT_ONCE || this == PermissionKind.REJECT_ALWAYS

internal object PermissionWords {
    private val actionWords =
        mapOf(
            ToolAction.READ to "read",
            ToolAction.EDIT to "edit",
            ToolAction.DELETE to "delete",
            ToolAction.MOVE to "move",
            ToolAction.SEARCH to "search",
            ToolAction.EXECUTE to "run",
            ToolAction.THINK to "think",
            ToolAction.FETCH to "fetch",
            ToolAction.SWITCH_MODE to "mode",
            ToolAction.MCP to "mcp",
            ToolAction.OTHER to "tool",
        )

    fun kind(tool: ToolCall): String = tool.row.verb ?: tool.row.server ?: actionWords[tool.row.action] ?: "tool"

    fun title(tool: ToolCall): String =
        when (kind(tool)) {
            "run" -> "Run a command?"
            "edit", "move", "delete" -> "Change a file?"
            "fetch" -> "Open a web page?"
            else -> "Allow this?"
        }

    // All of what the agent asks to run or touch, since the end of a command can change what it does.
    fun asked(tool: ToolCall): String {
        val command = (tool.rawInput as? JsonObject)?.get("command")
        if (command is JsonPrimitive && command.isString && command.content.isNotBlank()) return command.content.trim()
        if (command is JsonArray) {
            val words = command.mapNotNull { (it as? JsonPrimitive)?.takeIf { word -> word.isString }?.content }
            if (words.size == command.size) return words.joinToString(" ")
        }
        return tool.row.path ?: tool.row.target
    }
}
