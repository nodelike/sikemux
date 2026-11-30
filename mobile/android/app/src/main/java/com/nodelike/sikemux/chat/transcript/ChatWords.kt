package com.nodelike.sikemux.chat.transcript

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.core.ChatActivity
import com.nodelike.sikemux.core.ToolAction
import com.nodelike.sikemux.core.ToolCall
import com.nodelike.sikemux.core.ToolFamily
import com.nodelike.sikemux.core.ToolIntent
import com.nodelike.sikemux.core.ToolRow
import com.nodelike.sikemux.core.ToolStatus
import java.text.SimpleDateFormat
import java.util.Calendar
import java.util.Date
import java.util.Locale
import kotlin.math.max
import kotlin.math.roundToInt

@Immutable
data class DoingLine(
    val verb: String,
    val what: String? = null,
    val typed: Boolean = false,
) {
    companion object {
        fun of(
            verb: String,
            what: String? = null,
            typed: Boolean = false,
        ): DoingLine {
            val clean = what?.trim()?.takeIf { it.isNotEmpty() }
            return DoingLine(verb = verb, what = clean, typed = clean != null && typed)
        }
    }
}

val ToolCall.isRunning: Boolean
    get() =
        when (status ?: ToolStatus.PENDING) {
            ToolStatus.COMPLETED, ToolStatus.FAILED, ToolStatus.CANCELLED -> false
            else -> true
        }

object ChatWords {
    const val EARLIER_LOST = "Earlier messages are no longer kept."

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

    private val actionDoing =
        mapOf(
            ToolAction.READ to "Reading",
            ToolAction.EDIT to "Editing",
            ToolAction.DELETE to "Deleting",
            ToolAction.MOVE to "Moving",
            ToolAction.SEARCH to "Searching",
            ToolAction.EXECUTE to "Running a command",
            ToolAction.THINK to "Thinking",
            ToolAction.FETCH to "Fetching",
            ToolAction.SWITCH_MODE to "Switching mode",
            ToolAction.MCP to "Working",
            ToolAction.OTHER to "Working",
        )

    fun duration(ms: Double): String {
        val elapsed = max(0.0, ms)
        if (elapsed < 1_000.0) return "${elapsed.roundToInt()}ms"
        return elapsed((elapsed / 1_000.0).roundToInt())
    }

    fun elapsed(seconds: Int): String {
        val safe = max(0, seconds)
        if (safe < 60) return "${safe}s"
        if (safe < 3_600) return "${safe / 60}m %02ds".format(Locale.US, safe % 60)
        return "${safe / 3_600}h %02dm".format(Locale.US, (safe / 60) % 60)
    }

    fun calls(count: Int): String = if (count == 1) "1 tool call" else "$count tool calls"

    fun callCount(count: Int): String = if (count == 1) "1 call" else "$count calls"

    fun worked(
        tookMs: Long?,
        thought: Boolean,
    ): String {
        if (tookMs == null) return if (thought) "Thought" else "Worked"
        val spent = duration(tookMs.toDouble())
        return if (thought) "Thought for $spent" else "Worked for $spent"
    }

    fun rate(rate: Double): String =
        if (rate < 10.0) "~%.1f tok/s".format(Locale.US, rate) else "~${rate.roundToInt()} tok/s"

    fun tokens(count: Long): String =
        when {
            count >= 1_000_000L -> "%.1fM".format(Locale.US, count / 1_000_000.0)
            count >= 1_000L -> "%.1fk".format(Locale.US, count / 1_000.0)
            else -> count.toString()
        }

    fun bytes(count: Int): String =
        when {
            count >= 1_048_576 -> "%.1f MB".format(Locale.US, count / 1_048_576.0)
            count >= 1_024 -> "%.1f KB".format(Locale.US, count / 1_024.0)
            else -> "$count B"
        }

    fun capitalised(text: String): String {
        if (text.isEmpty()) return text
        val capped = text.replaceFirstChar { it.uppercaseChar() }
        return if (capped.endsWith(".")) capped else "$capped."
    }

    fun sent(
        atMs: Long,
        nowMs: Long = System.currentTimeMillis(),
    ): String = formatRelativeDate(atMs, nowMs) { clock -> "Today, $clock" }

    fun clock(
        atMs: Long,
        nowMs: Long = System.currentTimeMillis(),
    ): String = formatRelativeDate(atMs, nowMs) { clock -> clock }

    private fun formatRelativeDate(
        atMs: Long,
        nowMs: Long,
        today: (String) -> String,
    ): String {
        val date = Date(atMs)
        val now = Date(nowMs)
        val clock = SimpleDateFormat("HH:mm", Locale.getDefault()).format(date)
        val days = daysBetween(date, now)
        if (days == 0) return today(clock)
        if (days == 1) return "Yesterday, $clock"
        val calDate = Calendar.getInstance().apply { time = date }
        val calNow = Calendar.getInstance().apply { time = now }
        val pattern = if (calDate.get(Calendar.YEAR) == calNow.get(Calendar.YEAR)) "d MMM" else "d MMM yyyy"
        return "${SimpleDateFormat(pattern, Locale.getDefault()).format(date)}, $clock"
    }

    private fun daysBetween(
        earlier: Date,
        later: Date,
    ): Int {
        val startA =
            Calendar.getInstance().apply {
                time = earlier
                set(Calendar.HOUR_OF_DAY, 0)
                set(Calendar.MINUTE, 0)
                set(Calendar.SECOND, 0)
                set(Calendar.MILLISECOND, 0)
            }
        val startB =
            Calendar.getInstance().apply {
                time = later
                set(Calendar.HOUR_OF_DAY, 0)
                set(Calendar.MINUTE, 0)
                set(Calendar.SECOND, 0)
                set(Calendar.MILLISECOND, 0)
            }
        return ((startB.timeInMillis - startA.timeInMillis) / 86_400_000L).toInt()
    }

    fun toolKind(tool: ToolCall): String = tool.row.verb ?: tool.row.server ?: actionWords[tool.row.action] ?: "tool"

    fun doing(activity: ChatActivity?): DoingLine? =
        when (activity) {
            is ChatActivity.Retrying -> {
                val verb =
                    when {
                        activity.connection -> "Reconnecting"
                        activity.attempt != null -> "Retrying, attempt ${activity.attempt}"
                        else -> "Retrying"
                    }
                DoingLine.of(verb, activity.reason)
            }
            is ChatActivity.Call -> doingRow(activity.row)
            is ChatActivity.Subagent -> {
                val count = activity.count ?: 1L
                if (count > 1L) {
                    DoingLine.of("Waiting for $count subagents")
                } else {
                    DoingLine.of("Waiting for", formatHandle(activity.name))
                }
            }
            ChatActivity.Thinking -> DoingLine.of("Thinking")
            ChatActivity.Starting -> DoingLine.of("Starting agent")
            ChatActivity.Connecting -> DoingLine.of("Connecting to agent session")
            else -> null
        }

    private fun doingRow(row: ToolRow): DoingLine =
        doingExecutionIntent(row) ?: doingBrowseIntent(row) ?: fallbackDoing(row)

    private fun doingExecutionIntent(row: ToolRow): DoingLine? {
        val target = row.target
        val subject = row.subject ?: target
        val family = row.family
        return when (row.intent) {
            ToolIntent.RUN, ToolIntent.TEST, ToolIntent.BUILD, ToolIntent.GIT, ToolIntent.COMMIT ->
                when {
                    family == ToolFamily.SHELL -> DoingLine.of("Running", target, typed = true)
                    row.intent == ToolIntent.COMMIT -> DoingLine.of("Committing", target)
                    else -> null
                }
            ToolIntent.WAIT ->
                if (family == ToolFamily.WAITING && row.subject != null) {
                    DoingLine.of("Waiting for", formatHandle(subject))
                } else {
                    DoingLine.of("Waiting", target)
                }
            ToolIntent.MESSAGE -> DoingLine.of("Messaging", formatHandle(subject))
            ToolIntent.START ->
                DoingLine.of("Starting", if (family == ToolFamily.AGENTS) formatHandle(subject) else subject)
            ToolIntent.EDIT -> DoingLine.of("Editing", target)
            ToolIntent.WRITE -> DoingLine.of("Writing", target)
            else -> null
        }
    }

    private fun doingBrowseIntent(row: ToolRow): DoingLine? {
        val target = row.target
        val subject = row.subject ?: target
        val family = row.family
        return when (row.intent) {
            ToolIntent.READ ->
                if (family == ToolFamily.FILES || family == ToolFamily.SHELL) DoingLine.of("Reading", subject) else null
            ToolIntent.VIEW -> DoingLine.of("Reading", subject)
            ToolIntent.SEARCH ->
                if (family == ToolFamily.WEB) {
                    DoingLine.of("Searching the web for", subject)
                } else {
                    DoingLine.of("Searching for", subject, typed = true)
                }
            ToolIntent.LIST -> DoingLine.of("Listing", subject)
            ToolIntent.OPEN -> DoingLine.of("Opening", target)
            ToolIntent.CLICK ->
                DoingLine.of(if (family == ToolFamily.SIMULATOR) "Tapping" else "Clicking", target)
            ToolIntent.TYPE -> DoingLine.of("Typing", target)
            ToolIntent.LOOK -> DoingLine.of("Taking a screenshot")
            ToolIntent.FETCH -> DoingLine.of("Reading", target)
            else -> null
        }
    }

    private fun fallbackDoing(row: ToolRow): DoingLine =
        DoingLine.of(row.activity ?: actionDoing[row.action] ?: "Working")

    fun formatHandle(name: String): String = if (name.isEmpty() || name.startsWith("@")) name else "@$name"

    fun modelName(model: String): String {
        val bare = model.substringAfterLast('/').substringBefore('[')
        if (bare.startsWith("claude-")) return parseClaudeModel(bare) ?: bare
        if (bare.startsWith("gpt-")) return parseGptModel(bare) ?: bare
        return bare
    }

    private fun parseClaudeModel(bare: String): String? {
        val parts = bare.removePrefix("claude-").split('-').toMutableList()
        if (parts.lastOrNull()?.let { it.length == 8 && it.all(Char::isDigit) } == true) {
            parts.removeAt(parts.lastIndex)
        }
        val family = parts.firstOrNull().orEmpty()
        val major = parts.getOrNull(1)
        val minor = parts.getOrNull(2)
        val validFamily = family.isNotEmpty() && family.all { it in 'a'..'z' }
        val validMajor = major != null && major.all(Char::isDigit)
        if (!validFamily || !validMajor) return null
        val titled = family.replaceFirstChar { it.uppercaseChar() }
        val validMinor = minor != null && minor.length <= 2 && minor.all(Char::isDigit)
        return when {
            parts.size == 2 -> "$titled $major"
            parts.size == 3 && validMinor -> "$titled $major.$minor"
            else -> null
        }
    }

    private fun parseGptModel(bare: String): String? {
        val rest = bare.removePrefix("gpt-")
        val version = rest.substringBefore('-')
        if (version.isEmpty() || !version.all { it.isDigit() || it == '.' }) return null
        val variant =
            if ('-' in rest) {
                rest.substringAfter('-').split('-').joinToString(" ") { w ->
                    w.replaceFirstChar { it.uppercaseChar() }
                }
            } else {
                ""
            }
        return if (variant.isEmpty()) "GPT-$version" else "GPT-$version $variant"
    }
}
