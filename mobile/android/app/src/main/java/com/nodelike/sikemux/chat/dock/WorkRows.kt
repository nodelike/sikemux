package com.nodelike.sikemux.chat.dock

import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.requiredWidth
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.chat.transcript.AgentMarkIcon
import com.nodelike.sikemux.chat.transcript.ChatWords
import com.nodelike.sikemux.chat.transcript.LivingMatrix
import com.nodelike.sikemux.chat.transcript.activityText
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
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme

private val AGENT_INDENT = 26.dp
private const val QUIET_MARK = 0.6f

@Composable
internal fun RunningRows(
    work: DockWork,
    acts: DockActs,
) {
    work.subagents.forEach { SubagentRow(it, acts) }
    work.tasks.forEach { task ->
        TaskRow(task, acts)
        task.agents.orEmpty().forEach { WorkflowAgentRow(it, acts.agent.provider) }
    }
}

@Composable
private fun SubagentRow(
    card: SubagentCard,
    acts: DockActs,
) {
    DockRow(
        mark = { AgentMarkIcon(provider = acts.agent.provider, chief = false, sizeDp = 15f) },
        onClick = { acts.onOpenSubagent(card.sessionId) },
        onClickLabel = "Open subagent",
    ) {
        DockWords(name = card.name, detail = card.activityText().firstLine().takeIf { it != card.name })
        card.tokens?.takeIf { it > 0L }?.let { TokensMeta(it) }
        if (acts.canAct && card.canStop == true) StopAction(card.sessionId, acts) else LivingMatrix()
    }
}

@Composable
private fun TaskRow(
    task: AsyncTask,
    acts: DockActs,
) {
    val palette = SikemuxTheme.palette
    val paused = task.state == TaskState.PAUSED
    DockRow(
        mark = {
            BrandMark(vector = task.icon(), size = 14.dp, tint = if (paused) palette.inkFaint else palette.tertiary)
        },
    ) {
        DockWords(
            name = task.name.firstLine(),
            detail = if (paused) "paused" else task.detail(),
            mono = task.mono,
        )
        val agents = task.agents.orEmpty()
        val tokens = task.usage?.totalTokens?.takeIf { it > 0L }
        when {
            agents.isNotEmpty() -> DockMeta("${agents.finished()}/${agents.size} agents")
            tokens != null -> TokensMeta(tokens)
        }
        task.usage?.durationMs?.takeIf { it >= 1_000L }?.let {
            DockMeta(ChatWords.elapsed((it / 1_000L).toInt()))
        }
        if (acts.canAct && task.canStop) StopAction(task.asyncTaskId, acts)
    }
}

@Composable
private fun TokensMeta(tokens: Long) {
    DockMeta("${ChatWords.tokens(tokens)} tokens")
}

@Composable
private fun StopAction(
    id: String,
    acts: DockActs,
) {
    DockAction("Stop", busy = id in acts.stopping, onClick = { acts.onStop(listOf(id)) })
}

@Composable
private fun WorkflowAgentRow(
    agent: WorkflowAgent,
    provider: String,
) {
    val palette = SikemuxTheme.palette
    val quiet = agent.state == WorkflowAgentState.QUEUED || agent.state == WorkflowAgentState.COMPLETED
    DockRow(
        inset = AGENT_INDENT,
        gap = SikemuxSpace.s2,
        mark = {
            AgentMarkIcon(
                provider = provider,
                chief = false,
                sizeDp = 13f,
                modifier = Modifier.alpha(if (quiet) QUIET_MARK else 1f),
            )
        },
    ) {
        DockWords(
            name = agent.label,
            detail = agent.detail()?.takeIf { it != agent.label },
            nameColor = if (quiet) palette.tertiary else palette.ink,
            nameWeight = FontWeight.Normal,
        )
        agent.tokens?.takeIf { it > 0L }?.let { TokensMeta(it) }
        Box(contentAlignment = Alignment.Center, modifier = Modifier.size(14.dp)) {
            when (agent.state) {
                WorkflowAgentState.RUNNING -> LivingMatrix()
                WorkflowAgentState.COMPLETED ->
                    BrandMark(vector = PhoneIcons.Check, size = 11.dp, tint = palette.tertiary)
                WorkflowAgentState.FAILED ->
                    BrandMark(
                        vector = PhoneIcons.Close,
                        size = 11.dp,
                        tint = palette.danger,
                        contentDescription = "Failed",
                    )
                else -> Unit
            }
        }
    }
}

@Composable
internal fun QueuedRows(
    queued: List<QueuedMessage>,
    mail: List<AgentLetter>,
    acts: DockActs,
) {
    queued.forEach { QueuedRow(it, acts) }
    mail.forEach { LetterRow(it) }
}

@Composable
private fun QueuedRow(
    held: QueuedMessage,
    acts: DockActs,
) {
    val palette = SikemuxTheme.palette
    val files = held.paths.size.takeIf { it > 0 && held.text.isNotEmpty() }
    DockRow(mark = { BrandMark(vector = PhoneIcons.Clock, size = 14.dp, tint = palette.tertiary) }) {
        DockWords(
            name = held.label(),
            detail = null,
            nameColor = palette.secondary,
            nameWeight = FontWeight.Normal,
        )
        files?.let { DockMeta(if (it == 1) "1 file" else "$it files") }
        acts.onSteer?.let { steer -> DockAction("Steer", onClick = { steer(listOf(held.id)) }) }
        if (acts.canAct) {
            // Pressed past its own room, so the row stays as tight as the others.
            Box(
                contentAlignment = Alignment.Center,
                modifier =
                    Modifier
                        .size(width = 32.dp, height = DOCK_ROW)
                        .requiredWidth(DOCK_TOUCH)
                        .clickable(onClickLabel = "Remove", role = Role.Button) { acts.onDropQueued(held.id) },
            ) {
                BrandMark(
                    vector = PhoneIcons.Close,
                    size = 12.dp,
                    tint = palette.tertiary,
                    contentDescription = "Remove queued message",
                )
            }
        }
    }
}

@Composable
private fun LetterRow(letter: AgentLetter) {
    val trigger = letter.trigger
    DockRow(
        mark = {
            if (trigger != null) {
                BrandMark(vector = PhoneIcons.Timer, size = 14.dp, tint = SikemuxTheme.palette.tertiary)
            } else {
                AgentMarkIcon(
                    provider = letter.cli,
                    chief = false,
                    sizeDp = 15f,
                    agentId = letter.agentId,
                    name = letter.name,
                )
            }
        },
    ) {
        DockWords(
            name = trigger?.title ?: ChatWords.formatHandle(letter.name),
            detail = letter.text.firstLine().takeIf { it.isNotEmpty() },
        )
    }
}

@Composable
internal fun HandoffRow(
    handoff: Handoff,
    acts: DockActs,
) {
    DockRow(mark = { AgentMarkIcon(provider = handoff.from, chief = false, sizeDp = 15f) }) {
        DockWords(
            name =
                if (handoff.forkedFrom == null) {
                    "Hands over to ${acts.agent.label}"
                } else {
                    "Forked from ${handoff.from}"
                },
            detail = "~${(handoff.tokens + 999L) / 1_000L}k tokens",
        )
        if (acts.canAct) DockAction("Leave out", onClick = acts.onDropHandoff)
    }
}

@Composable
internal fun PlanRows(plan: List<PlanEntry>) {
    val palette = SikemuxTheme.palette
    plan.forEach { step ->
        DockRow(
            mark = {
                when (step.status) {
                    PlanStatus.COMPLETED ->
                        BrandMark(vector = PhoneIcons.Check, size = 12.dp, tint = palette.tertiary)
                    PlanStatus.IN_PROGRESS -> LivingMatrix()
                    else -> Box(modifier = Modifier.size(8.dp).border(1.5.dp, palette.rest, CircleShape))
                }
            },
        ) {
            val now = step.status == PlanStatus.IN_PROGRESS
            DockWords(
                name = step.content.firstLine(),
                detail = null,
                nameColor =
                    when (step.status) {
                        PlanStatus.COMPLETED -> palette.tertiary
                        PlanStatus.IN_PROGRESS -> palette.ink
                        else -> palette.secondary
                    },
                nameWeight = if (now) FontWeight.Medium else FontWeight.Normal,
            )
        }
    }
}
