package com.nodelike.sikemux.chat.transcript

import androidx.compose.runtime.Immutable
import androidx.compose.ui.graphics.vector.ImageVector
import com.nodelike.sikemux.core.AgentLetter
import com.nodelike.sikemux.core.AsyncTask
import com.nodelike.sikemux.core.GuestMessage
import com.nodelike.sikemux.core.Handoff
import com.nodelike.sikemux.core.PlanEntry
import com.nodelike.sikemux.core.PlanStatus
import com.nodelike.sikemux.core.QueuedMessage
import com.nodelike.sikemux.core.SubagentCard
import com.nodelike.sikemux.core.TaskState
import com.nodelike.sikemux.core.WorkflowAgentState
import com.nodelike.sikemux.design.PhoneIcons

@Immutable
data class LiveTaskGroup(
    val kind: String,
    val tasks: List<AsyncTask>,
)

@Immutable
data class LivePiece(
    val id: String,
    val count: String,
    val word: String,
    val kind: String,
)

@Immutable
data class LiveWork(
    val handoff: Handoff?,
    val guests: List<GuestMessage>,
    val subagents: List<SubagentCard>,
    val tasks: List<LiveTaskGroup>,
    val queued: List<QueuedMessage>,
    val mail: List<AgentLetter>,
    val plan: List<PlanEntry>,
) {
    val planOpen: Boolean get() = plan.any { it.status != PlanStatus.COMPLETED }

    val any: Boolean
        get() =
            handoff != null || guests.isNotEmpty() || subagents.isNotEmpty() ||
                tasks.isNotEmpty() || queued.isNotEmpty() || mail.isNotEmpty() || planOpen

    val runningTasks: List<AsyncTask>
        get() = tasks.flatMap { grp -> grp.tasks.filter { it.state == TaskState.RUNNING } }

    val working: Boolean get() = subagents.isNotEmpty() || runningTasks.isNotEmpty()

    val lines: List<String>
        get() {
            val out = ArrayList<String>()
            subagents.forEach { out.add("${ChatWords.formatHandle(it.name)} · ${it.activityText()}") }
            runningTasks.forEach { task ->
                out.add(listOfNotNull(task.name, taskDetail(task)).joinToString(" · "))
                task.agents.orEmpty().filter { it.state == WorkflowAgentState.RUNNING }.forEach { ag ->
                    out.add(listOfNotNull(ag.label, ag.activity ?: ag.phase).joinToString(" · "))
                }
            }
            return out
        }

    val pieces: List<LivePiece>
        get() {
            val out = ArrayList<LivePiece>()
            handoff?.let { h ->
                out.add(LivePiece("handoff", "~${(h.tokens + 999L) / 1_000L}k", "handoff", "handoff:${h.from}"))
            }
            if (guests.isNotEmpty()) out.add(LivePiece("guests", guests.size.toString(), "from guests", "guests"))
            if (subagents.isNotEmpty()) {
                out.add(
                    LivePiece(
                        "subagents",
                        subagents.size.toString(),
                        kindWord("subagent", subagents.size),
                        "subagents",
                    ),
                )
            }
            tasks.forEach { grp ->
                out.add(
                    LivePiece(
                        "task:${grp.kind}",
                        grp.tasks.size.toString(),
                        kindWord(grp.kind, grp.tasks.size),
                        "task:${grp.kind}",
                    ),
                )
            }
            val qCount = queued.size + mail.size
            if (qCount > 0) out.add(LivePiece("queued", qCount.toString(), "queued", "queued"))
            if (planOpen) {
                val done = plan.count { it.status == PlanStatus.COMPLETED }
                out.add(LivePiece("plan", "$done/${plan.size}", "plan", "plan"))
            }
            return out
        }

    companion object {
        fun from(rows: ChatRows): LiveWork {
            val grouped = LinkedHashMap<String, MutableList<AsyncTask>>()
            for (task in rows.head.tasks) {
                val kind = task.taskType.ifEmpty { "task" }
                grouped.getOrPut(kind) { ArrayList() }.add(task)
            }
            return LiveWork(
                handoff = rows.head.handoff,
                guests = rows.head.guests.orEmpty(),
                subagents = rows.head.runningSubagents,
                tasks = grouped.map { (k, v) -> LiveTaskGroup(k, v) },
                queued = rows.head.queued,
                mail = rows.head.mail.orEmpty(),
                plan = rows.head.plan.orEmpty(),
            )
        }

        fun kindWord(
            kind: String,
            count: Int,
        ): String =
            when (kind) {
                "subagent" -> if (count == 1) "subagent" else "subagents"
                "task" -> if (count == 1) "task" else "tasks"
                "shell" -> if (count == 1) "shell" else "shells"
                "workflow" -> if (count == 1) "workflow" else "workflows"
                else -> if (count == 1) kind else "${kind}s"
            }

        fun taskDetail(task: AsyncTask): String? {
            val detail =
                listOfNotNull(task.summary, task.description, task.lastToolName, task.taskType)
                    .firstOrNull { it.isNotBlank() && it != task.name }
            return listOfNotNull(task.owner?.let { "from $it" }, detail).joinToString(" · ").takeIf { it.isNotEmpty() }
        }

        fun queuedLabel(message: QueuedMessage): String =
            message.text.ifEmpty {
                (message.paths.map { it.substringAfterLast('/') } + message.context.map { it.title }).joinToString(", ")
            }
    }
}

internal fun liveTaskIcon(kind: String): ImageVector =
    when (kind) {
        "shell" -> PhoneIcons.Command
        "workflow" -> PhoneIcons.Workflow
        else -> PhoneIcons.Timer
    }
