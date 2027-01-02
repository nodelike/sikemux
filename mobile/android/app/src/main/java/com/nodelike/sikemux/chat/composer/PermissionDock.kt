package com.nodelike.sikemux.chat.composer

import androidx.compose.foundation.BorderStroke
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
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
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
import androidx.compose.ui.unit.DpOffset
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.chat.dock.DOCK_TOUCH
import com.nodelike.sikemux.core.DiffSummary
import com.nodelike.sikemux.core.PermissionAsk
import com.nodelike.sikemux.core.PermissionKind
import com.nodelike.sikemux.core.PermissionOption
import com.nodelike.sikemux.core.ToolAction
import com.nodelike.sikemux.core.ToolCall
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.fadeScrollSides
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

// Lets the command line up under the title, past the shield.
private val UNDER_TITLE = 24.dp
private val MENU_GAP = 8.dp
private const val SHORT_ANSWER = 12

private data class PermissionAnswer(
    val optionId: String?,
    val label: String,
    val rejects: Boolean,
    val lasts: Boolean = false,
) {
    // A short answer, or one that holds from now on, keeps the agent's own words.
    fun onButton(plain: String): String = if (lasts || label.length <= SHORT_ANSWER) label else plain
}

/** What an agent asks leave for: the title, the exact command on one line, and its own answers. */
@Composable
fun PermissionDock(
    requests: List<PermissionAsk>,
    answering: Set<String>,
    onAnswer: (requestId: String, optionId: String?) -> Unit,
    modifier: Modifier = Modifier,
) {
    if (requests.isEmpty()) return
    val haptics = LocalHaptics.current
    var page by rememberSaveable { mutableIntStateOf(0) }
    val index = page.coerceAtMost(requests.size - 1)
    val request = requests[index]
    val answers = remember(request) { PermissionAnswers.of(request.options) }
    Column(modifier = modifier.fillMaxWidth().padding(bottom = SikemuxSpace.s1)) {
        TitleLine(PermissionWords.title(request.toolCall), index, requests.size) { page = it }
        key(request.requestId) {
            CommandLine(
                command = PermissionWords.asked(request.toolCall),
                run = PermissionWords.kind(request.toolCall) == "run",
                diff = request.diff,
            )
        }
        AnswerLine(answers, busy = request.requestId in answering) { answer ->
            if (answer.rejects) haptics.askDeny() else haptics.askApprove()
            onAnswer(request.requestId, answer.optionId)
        }
    }
}

@Composable
private fun TitleLine(
    title: String,
    index: Int,
    count: Int,
    onPage: (Int) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().heightIn(min = DOCK_TOUCH).padding(start = SikemuxSpace.s3h),
    ) {
        BrandMark(PhoneIcons.ShieldBolt, size = 16.dp, tint = palette.warn)
        Text(
            title,
            style = typography.ui(14.5f, FontWeight.SemiBold),
            color = palette.ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f).padding(horizontal = SikemuxSpace.s2),
        )
        if (count > 1) {
            PageArrow(back = true, enabled = index > 0) { onPage(index - 1) }
            Text(
                "${index + 1} of $count",
                style = typography.ui(12f, FontWeight.Medium).copy(fontFeatureSettings = "tnum"),
                color = palette.tertiary,
                modifier = Modifier.semantics { contentDescription = "Request ${index + 1} of $count" },
            )
            PageArrow(back = false, enabled = index < count - 1) { onPage(index + 1) }
        }
    }
}

@Composable
private fun PageArrow(
    back: Boolean,
    enabled: Boolean,
    onClick: () -> Unit,
) {
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            Modifier
                .size(DOCK_TOUCH)
                .alpha(if (enabled) 1f else 0.35f)
                .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
                .semantics { contentDescription = if (back) "Previous request" else "Next request" },
    ) {
        BrandMark(
            PhoneIcons.Chevron,
            size = 12.dp,
            tint = SikemuxTheme.palette.secondary,
            modifier = Modifier.rotate(if (back) 180f else 0f),
        )
    }
}

// The whole command stays on one line that scrolls sideways, so a long one never pushes the answers off the screen.
@Composable
private fun CommandLine(
    command: String,
    run: Boolean,
    diff: DiffSummary?,
) {
    val palette = SikemuxTheme.palette
    val scroll = rememberScrollState()
    val line = remember(command) { command.lineSequence().joinToString(" ↵ ") { it.trim() } }
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().padding(start = SikemuxSpace.s3h + UNDER_TITLE, end = SikemuxSpace.s3h),
    ) {
        Text(
            buildAnnotatedString {
                if (run) withStyle(SpanStyle(color = palette.tertiary)) { append("$ ") }
                append(line)
                if (diff != null) {
                    withStyle(SpanStyle(color = palette.gitAdded)) { append("  +${diff.adds}") }
                    withStyle(SpanStyle(color = palette.gitDeleted)) { append(" −${diff.dels}") }
                }
            },
            style = SikemuxTheme.typography.mono(13f),
            color = palette.secondary,
            maxLines = 1,
            softWrap = false,
            modifier =
                Modifier
                    .fadeScrollSides(scroll, start = 28.dp, end = 44.dp)
                    .horizontalScroll(scroll)
                    .padding(vertical = SikemuxSpace.s1),
        )
    }
}

@Composable
private fun AnswerLine(
    answers: PermissionAnswers,
    busy: Boolean,
    onAnswer: (PermissionAnswer) -> Unit,
) {
    Row(
        horizontalArrangement = Arrangement.End,
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .alpha(if (busy) 0.5f else 1f)
                .padding(end = if (answers.more.isEmpty()) SikemuxSpace.s3h else 0.dp),
    ) {
        answers.no?.let { AnswerButton(it.onButton("No"), filled = false, enabled = !busy) { onAnswer(it) } }
        answers.yes?.let { AnswerButton(it.onButton("Yes"), filled = true, enabled = !busy) { onAnswer(it) } }
        if (answers.more.isNotEmpty()) MoreAnswers(answers.more, enabled = !busy, onAnswer = onAnswer)
    }
}

@Composable
private fun RowScope.AnswerButton(
    label: String,
    filled: Boolean,
    enabled: Boolean,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            Modifier
                .weight(1f, fill = false)
                .heightIn(min = DOCK_TOUCH)
                .clickable(
                    enabled = enabled,
                    role = Role.Button,
                    interactionSource = interaction,
                    indication = null,
                    onClick = onClick,
                ),
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier =
                Modifier
                    .alpha(if (pressed) 0.7f else 1f)
                    .defaultMinSize(minWidth = if (filled) 84.dp else 64.dp, minHeight = 36.dp)
                    .clip(RoundedCornerShape(SikemuxSpace.s2))
                    .background(if (filled) palette.ink else Color.Transparent)
                    .padding(horizontal = SikemuxSpace.s3),
        ) {
            Text(
                label,
                style = SikemuxTheme.typography.ui(14f, if (filled) FontWeight.SemiBold else FontWeight.Medium),
                color = if (filled) palette.ground else palette.secondary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

// The agent's other answers, over the dock so the card keeps its shape.
@Composable
private fun MoreAnswers(
    answers: List<PermissionAnswer>,
    enabled: Boolean,
    onAnswer: (PermissionAnswer) -> Unit,
) {
    val palette = SikemuxTheme.palette
    var shown by remember { mutableStateOf(false) }
    Box {
        Box(
            contentAlignment = Alignment.Center,
            modifier =
                Modifier
                    .size(DOCK_TOUCH)
                    .clickable(enabled = enabled, role = Role.Button) { shown = true }
                    .semantics { contentDescription = "More answers" },
        ) { BrandMark(PhoneIcons.More, size = 18.dp, tint = palette.secondary) }
        DropdownMenu(
            expanded = shown,
            onDismissRequest = { shown = false },
            offset = DpOffset(-MENU_GAP, 0.dp),
            shape = RoundedCornerShape(SikemuxRadius.row),
            containerColor = palette.raised,
            tonalElevation = 0.dp,
            border = BorderStroke(1.dp, palette.borderStrong),
        ) {
            answers.forEach { answer ->
                DropdownMenuItem(
                    text = {
                        Text(answer.label, style = SikemuxTheme.typography.ui(14f), color = palette.ink)
                    },
                    onClick = {
                        shown = false
                        onAnswer(answer)
                    },
                )
            }
        }
    }
}

// The agent's first no and first yes stand on the card and the rest go behind the dots. Cancel stands in for a no it
// does not offer.
private data class PermissionAnswers(
    val no: PermissionAnswer?,
    val yes: PermissionAnswer?,
    val more: List<PermissionAnswer>,
) {
    companion object {
        fun of(options: List<PermissionOption>): PermissionAnswers {
            val no =
                options.firstOrNull { it.kind == PermissionKind.REJECT_ONCE }
                    ?: options.firstOrNull { it.kind.rejects }
            val yes =
                options.firstOrNull { it.kind == PermissionKind.ALLOW_ONCE }
                    ?: options.firstOrNull { it.kind == PermissionKind.ALLOW_ALWAYS }
            val rest = options.filter { it !== no && it !== yes }
            return PermissionAnswers(
                no = no?.let(::answer) ?: PermissionAnswer(null, "Cancel", rejects = true),
                yes = yes?.let(::answer),
                more = rest.map(::answer),
            )
        }

        private fun answer(option: PermissionOption) =
            PermissionAnswer(
                optionId = option.optionId,
                label = option.name,
                rejects = option.kind.rejects,
                lasts = option.kind == PermissionKind.ALLOW_ALWAYS || option.kind == PermissionKind.REJECT_ALWAYS,
            )
    }
}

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
