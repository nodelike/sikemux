package com.nodelike.sikemux.chat.dock

import androidx.compose.runtime.Immutable
import androidx.compose.ui.graphics.vector.ImageVector
import com.nodelike.sikemux.core.AgentLetter
import com.nodelike.sikemux.core.AsyncTask
import com.nodelike.sikemux.core.Handoff
import com.nodelike.sikemux.core.PlanEntry
import com.nodelike.sikemux.core.PlanStatus
import com.nodelike.sikemux.core.QueuedMessage
import com.nodelike.sikemux.core.SubagentCard
import com.nodelike.sikemux.core.TaskState
import com.nodelike.sikemux.core.WorkflowAgent
import com.nodelike.sikemux.core.WorkflowAgentState
import com.nodelike.sikemux.design.PhoneIcons

/** The lists the dock keeps, in the order their counts stand in. */
enum class DockSection { TEAM, RUNNING, QUEUED, PLAN }

/** What is going on around a chat: what the dock above its composer lists. */
@Immutable
data class DockWork(
    val teammates: List<Teammate> = emptyList(),
    val subagents: List<SubagentCard> = emptyList(),
    val tasks: List<AsyncTask> = emptyList(),
    val queued: List<QueuedMessage> = emptyList(),
    val mail: List<AgentLetter> = emptyList(),
    val plan: List<PlanEntry> = emptyList(),
    val handoff: Handoff? = null,
) {
    val sections: List<DockSection> =
        buildList {
            if (teammates.isNotEmpty()) add(DockSection.TEAM)
            if (subagents.isNotEmpty() || tasks.isNotEmpty()) add(DockSection.RUNNING)
            if (queued.isNotEmpty() || mail.isNotEmpty()) add(DockSection.QUEUED)
            if (plan.any { it.status != PlanStatus.COMPLETED }) add(DockSection.PLAN)
        }

    val any: Boolean get() = sections.isNotEmpty() || handoff != null

    val needYou: Int get() = teammates.count { it.needsYou }

    val planDone: Int get() = plan.count { it.status == PlanStatus.COMPLETED }

    val stoppable: List<String>
        get() =
            subagents.filter { it.canStop == true }.map { it.sessionId } +
                tasks.filter { it.canStop }.map { it.asyncTaskId }

    val runningNow: Boolean get() = subagents.isNotEmpty() || tasks.any { it.state == TaskState.RUNNING }

    fun count(section: DockSection): Int =
        when (section) {
            DockSection.TEAM -> teammates.size
            DockSection.RUNNING -> subagents.size + tasks.size
            DockSection.QUEUED -> queued.size + mail.size
            DockSection.PLAN -> plan.size
        }
}

internal fun AsyncTask.icon(): ImageVector =
    when (taskType) {
        "shell" -> PhoneIcons.Terminal
        "workflow" -> PhoneIcons.Workflow
        else -> PhoneIcons.Timer
    }

internal val AsyncTask.mono: Boolean get() = taskType == "shell" || taskType == "monitor"

internal fun AsyncTask.detail(): String? {
    val said = listOfNotNull(summary, description).firstOrNull { it.isNotBlank() && it != name }?.firstLine()
    return listOfNotNull(owner?.let { "from $it" }, said).joinToString(" · ").takeIf { it.isNotEmpty() }
}

// An agent that failed has finished too, as on the Mac.
internal fun List<WorkflowAgent>.finished(): Int =
    count { it.state == WorkflowAgentState.COMPLETED || it.state == WorkflowAgentState.FAILED }

internal fun WorkflowAgent.detail(): String? =
    when (state) {
        WorkflowAgentState.FAILED -> error ?: phase
        WorkflowAgentState.RUNNING -> activity ?: phase
        else -> phase
    }?.firstLine()

internal fun QueuedMessage.label(): String =
    text.ifEmpty {
        (paths.map { it.substringAfterLast('/') } + context.map { it.title }).joinToString(", ")
    }.firstLine()

internal fun String.firstLine(): String = lineSequence().firstOrNull { it.isNotBlank() }?.trim() ?: trim()
