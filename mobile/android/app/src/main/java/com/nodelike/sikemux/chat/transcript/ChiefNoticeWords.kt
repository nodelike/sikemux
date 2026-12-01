package com.nodelike.sikemux.chat.transcript

import com.nodelike.sikemux.core.BoardUpdateParams
import com.nodelike.sikemux.core.CardStatus
import com.nodelike.sikemux.core.ChiefWeek
import com.nodelike.sikemux.core.ClosedCard
import com.nodelike.sikemux.core.DecidedLine
import com.nodelike.sikemux.core.GoalMarker
import com.nodelike.sikemux.core.GoalMoment
import com.nodelike.sikemux.core.KeptRule
import com.nodelike.sikemux.core.OverruleParams
import com.nodelike.sikemux.core.OverruledDecision
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.RuleChange
import com.nodelike.sikemux.core.SliceState
import com.nodelike.sikemux.core.Store
import com.nodelike.sikemux.core.UndoOverruleParams
import com.nodelike.sikemux.core.call
import java.text.DateFormat
import java.util.Calendar
import java.util.Date

internal object ChiefNoticeWords {
    const val DECIDED = "Decided"
    const val OVERRULE = "Overrule"
    const val UNDO = "Undo"
    const val OVERRULED = "Overruled"
    const val OVERRULED_UNDONE = "Overruled, then undone"
    const val CLOSED_BY_ITSELF = "Closed by itself"
    const val CLOSED_REOPENED = "Closed by itself, then reopened"

    fun quoted(text: String): String = "“$text”"

    fun overruledHead(overruled: OverruledDecision): String =
        if (overruled.undone == true) OVERRULED_UNDONE else OVERRULED

    fun overruledWhy(overruled: OverruledDecision): String? =
        when {
            overruled.undone == true && overruled.stillKept == true ->
                "It stands again, but decisions like this still come to you: remove the rule in the Playbook"
            overruled.undone == true -> "It stands again"
            overruled.rule != null && overruled.org != null && overruled.waiting == true ->
                "Decisions like this come to you from now on, a rule waiting for ${overruled.org}'s admins"
            overruled.rule != null && overruled.org != null ->
                "Decisions like this come to you from now on, a rule for ${overruled.org}"
            overruled.rule != null -> "Decisions like this come to you from now on"
            else -> null
        }

    fun closedHead(closed: ClosedCard): String = if (closed.reopened == true) CLOSED_REOPENED else CLOSED_BY_ITSELF

    fun checkPassed(commit: String): String = "The check passed on ${commit.take(7)}"

    fun ruleChange(line: RuleChange): Pair<String, String?> =
        when {
            line.moved == true && line.restored == true -> "Moved back" to null
            line.moved == true -> {
                val target =
                    if (line.store == Store.PERSONAL) "to yours" else "to ${projectLabel(line.project)}"
                "Rule moved" to target
            }
            line.restored == true -> "Rule back" to line.backBy?.let { "by @$it" }
            line.commit != null -> "Now a check" to line.commit.take(7)
            line.was != null -> "Rule changed" to "by @${line.by}"
            else -> "Rule removed" to "by @${line.by}"
        }

    fun keptRuleHead(rule: KeptRule): String {
        val project = projectLabel(rule.project)
        val sensitive = rule.sensitive == true
        return when {
            rule.undone == true && rule.knowledge == true -> "Kept as a note, then undone"
            rule.undone == true -> "Kept as a rule, then undone"
            rule.org != null && rule.waiting == true -> "Kept as a rule, waiting for ${rule.org}'s admins"
            rule.org != null -> "Kept as a rule for ${rule.org}"
            rule.store == Store.PERSONAL && sensitive -> "Kept privately for all projects"
            rule.store == Store.PERSONAL -> "Kept for all projects"
            sensitive -> "Kept privately for $project"
            else -> "Kept for $project"
        }
    }

    fun weekCame(epochMs: Long): String {
        val cal = Calendar.getInstance().apply { timeInMillis = epochMs }
        val day =
            when (cal.get(Calendar.DAY_OF_WEEK)) {
                Calendar.SUNDAY -> "Sunday"
                Calendar.MONDAY -> "Monday"
                Calendar.TUESDAY -> "Tuesday"
                Calendar.WEDNESDAY -> "Wednesday"
                Calendar.THURSDAY -> "Thursday"
                Calendar.FRIDAY -> "Friday"
                else -> "Saturday"
            }
        val time = DateFormat.getTimeInstance(DateFormat.SHORT).format(Date(epochMs))
        return "$day · $time"
    }

    fun weekCount(week: ChiefWeek): String {
        val first =
            when {
                week.decided == 1L && week.overruled == 0L ->
                    "Last week I decided 1 thing, and you overruled none."
                week.decided == 1L ->
                    "Last week I decided 1 thing, and you overruled ${week.overruled}."
                week.overruled == 0L ->
                    "Last week I decided ${week.decided} things, and you overruled none."
                else ->
                    "Last week I decided ${week.decided} things, and you overruled ${week.overruled}."
            }
        if (week.answered == 0L) return first
        val second =
            if (week.answered == 1L) {
                "You answered ${week.asPicked} of 1 ask as I picked."
            } else {
                "You answered ${week.asPicked} of ${week.answered} asks as I picked."
            }
        return "$first $second"
    }

    fun goalSaid(goal: GoalMarker): Pair<SliceState, String> =
        when (goal.moment ?: GoalMoment.STARTED) {
            GoalMoment.STEP -> SliceState.DONE to "Step done"
            GoalMoment.DONE -> SliceState.DONE to "Goal done"
            GoalMoment.STOPPED ->
                (if (goal.state == SliceState.FAILED) SliceState.FAILED else SliceState.WAITING) to "Goal stopped"
            else ->
                when (goal.state) {
                    SliceState.NEEDS_YOU -> SliceState.NEEDS_YOU to "Goal needs you"
                    SliceState.WAITING -> SliceState.WAITING to "Goal waiting"
                    else -> goal.state to "Goal"
                }
        }

    fun goalProgress(goal: GoalMarker): String? {
        val steps = goal.steps?.takeIf { it.isNotEmpty() } ?: return null
        val done = steps.count { it == SliceState.DONE }
        return if (goal.ofGates == true) "$done of ${steps.size} gates" else "$done of ${steps.size} done"
    }

    private fun projectLabel(path: String): String =
        path.trimEnd('/', '\\').substringAfterLast('/').substringAfterLast('\\').ifEmpty { path }
}

internal suspend fun ChatSession.overruleDecision(decided: DecidedLine) {
    val conn = openConnection()
    conn.call(
        PhoneCall.OverruleDecision,
        OverruleParams(project = decided.project, goal = decided.goal, decision = decided.decision),
    )
}

internal suspend fun ChatSession.undoOverrule(overruled: OverruledDecision) {
    val conn = openConnection()
    conn.call(
        PhoneCall.UndoOverrule,
        UndoOverruleParams(project = overruled.project, goal = overruled.goal, decision = overruled.decision),
    )
}

internal suspend fun ChatSession.reopenCard(closed: ClosedCard) {
    val conn = openConnection()
    conn.call(
        PhoneCall.BoardUpdate,
        BoardUpdateParams(project = closed.project, id = closed.card, status = CardStatus.PROGRESS),
    )
}
