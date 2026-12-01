package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.AgentLetter
import com.nodelike.sikemux.core.GuestMessage
import com.nodelike.sikemux.core.PlanEntry
import com.nodelike.sikemux.core.PlanStatus
import com.nodelike.sikemux.core.QueuedMessage
import com.nodelike.sikemux.core.SubagentCard
import com.nodelike.sikemux.core.TaskState
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SectionLabel
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.mixedWith
import com.nodelike.sikemux.haptics.Haptics

@Composable
internal fun LiveSubagentsSection(
    subagents: List<SubagentCard>,
    provider: String,
    canAct: Boolean,
    stoppingTasks: Set<String>,
    onStopTask: (String) -> Unit,
) {
    if (subagents.isEmpty()) return
    val palette = SikemuxTheme.palette
    SectionLabel(text = LiveWork.kindWord("subagent", subagents.size), count = subagents.size)
    subagents.forEach { sub ->
        LiveItemRow(
            title = ChatWords.formatHandle(sub.name),
            detail = sub.activityText(),
            cost = sub.costLabel(),
            mark = { AgentMarkIcon(provider = provider, chief = false, sizeDp = 16f) },
            end = {
                if (canAct && sub.canStop == true) {
                    SmallSheetAction("Stop", busy = sub.sessionId in stoppingTasks) {
                        Haptics.askDeny()
                        onStopTask(sub.sessionId)
                    }
                } else {
                    CircularProgressIndicator(
                        color = palette.accent,
                        strokeWidth = 1.5.dp,
                        modifier = Modifier.size(14.dp),
                    )
                }
            },
        )
    }
}

@Composable
internal fun LiveTasksSection(
    groups: List<LiveTaskGroup>,
    canAct: Boolean,
    stoppingTasks: Set<String>,
    onStopTask: (String) -> Unit,
) {
    val palette = SikemuxTheme.palette
    groups.forEach { group ->
        SectionLabel(text = LiveWork.kindWord(group.kind, group.tasks.size), count = group.tasks.size)
        group.tasks.forEach { task ->
            LiveItemRow(
                title = task.name,
                detail = if (task.state == TaskState.PAUSED) "paused" else LiveWork.taskDetail(task),
                mark = {
                    BrandMark(
                        vector = liveTaskIcon(group.kind),
                        size = 15.dp,
                        tint = if (task.state == TaskState.PAUSED) palette.warn else palette.inkDim,
                    )
                },
                end = {
                    if (canAct && task.canStop) {
                        SmallSheetAction("Stop", busy = task.asyncTaskId in stoppingTasks) {
                            Haptics.askDeny()
                            onStopTask(task.asyncTaskId)
                        }
                    }
                },
            )
        }
    }
}

@Composable
internal fun LiveGuestsSection(
    guests: List<GuestMessage>,
    canAct: Boolean,
    onSendGuest: (String) -> Unit,
    onDismissGuest: (String) -> Unit,
) {
    if (guests.isEmpty()) return
    val palette = SikemuxTheme.palette
    SectionLabel(text = "from guests", count = guests.size)
    guests.forEach { guest ->
        LiveItemRow(
            title = guest.name?.let { "$it · guest" } ?: "Guest",
            detail = guest.text,
            mark = { BrandMark(vector = PhoneIcons.Link, size = 15.dp, tint = palette.inkDim) },
            end = {
                if (canAct) {
                    SmallSheetAction("Send") { onSendGuest(guest.id) }
                    BrandMark(
                        vector = PhoneIcons.Close,
                        size = 13.dp,
                        tint = palette.inkDim,
                        modifier = Modifier.clickable { onDismissGuest(guest.id) }.padding(6.dp),
                    )
                }
            },
        )
    }
}

@Composable
internal fun LiveQueuedSection(
    queued: List<QueuedMessage>,
    mail: List<AgentLetter>,
    steerable: Boolean,
    onSteerQueued: (List<String>) -> Unit,
    onDropQueued: (String) -> Unit,
) {
    if (queued.isEmpty() && mail.isEmpty()) return
    val palette = SikemuxTheme.palette
    SectionLabel(
        text = "queued",
        count = queued.size + mail.size,
        action =
            if (steerable && queued.size > 1) {
                { SmallSheetAction("Steer all") { onSteerQueued(queued.map { it.id }) } }
            } else {
                null
            },
    )
    queued.forEach { held ->
        val filesDetail =
            held.paths.size.takeIf { it > 0 && held.text.isNotEmpty() }
                ?.let { if (it == 1) "1 file" else "$it files" }
        LiveItemRow(
            title = LiveWork.queuedLabel(held),
            detail = filesDetail,
            mark = { BrandMark(vector = PhoneIcons.Clock, size = 15.dp, tint = palette.inkDim) },
            end = {
                if (steerable) SmallSheetAction("Steer") { onSteerQueued(listOf(held.id)) }
                BrandMark(
                    vector = PhoneIcons.Close,
                    size = 13.dp,
                    tint = palette.inkDim,
                    modifier = Modifier.clickable { onDropQueued(held.id) }.padding(6.dp),
                )
            },
        )
    }
    mail.forEach { letter ->
        LiveItemRow(
            title = letter.trigger?.title ?: ChatWords.formatHandle(letter.name),
            detail = letter.text,
            mark = {
                if (letter.trigger != null) {
                    BrandMark(vector = PhoneIcons.Timer, size = 15.dp, tint = palette.inkDim)
                } else {
                    AgentMarkIcon(
                        provider = letter.cli,
                        chief = false,
                        sizeDp = 16f,
                        agentId = letter.agentId,
                        name = letter.name,
                    )
                }
            },
            end = {},
        )
    }
}

@Composable
internal fun LivePlanSection(plan: List<PlanEntry>) {
    if (plan.isEmpty()) return
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val done = plan.count { it.status == PlanStatus.COMPLETED }
    SectionLabel(
        text = "plan",
        action = {
            Text(text = "$done of ${plan.size}", style = typography.ui(11f), color = palette.inkDim)
        },
    )
    plan.forEach { entry ->
        Row(
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            verticalAlignment = Alignment.Top,
            modifier = Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 7.dp),
        ) {
            Box(contentAlignment = Alignment.Center, modifier = Modifier.size(20.dp)) {
                when (entry.status) {
                    PlanStatus.COMPLETED ->
                        BrandMark(
                            vector = PhoneIcons.Check,
                            size = 14.dp,
                            tint = palette.live.mixedWith(palette.inkDim, 0.5f),
                        )
                    PlanStatus.IN_PROGRESS ->
                        CircularProgressIndicator(
                            color = palette.accent,
                            strokeWidth = 1.5.dp,
                            modifier = Modifier.size(13.dp),
                        )
                    else -> Box(modifier = Modifier.size(8.dp).border(1.5.dp, palette.rest, CircleShape))
                }
            }
            Text(
                text = entry.content,
                style = typography.ui(14f),
                color =
                    when (entry.status) {
                        PlanStatus.COMPLETED -> palette.tertiary
                        PlanStatus.IN_PROGRESS -> palette.ink
                        else -> palette.secondary
                    },
                modifier = Modifier.weight(1f),
            )
        }
    }
}

@Composable
internal fun LiveItemRow(
    title: String,
    detail: String?,
    cost: String? = null,
    mark: @Composable () -> Unit,
    end: @Composable () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .defaultMinSize(minHeight = 48.dp)
                .padding(horizontal = 8.dp, vertical = 6.dp),
    ) {
        Box(contentAlignment = Alignment.Center, modifier = Modifier.size(20.dp)) { mark() }
        Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(
                text = title,
                style = typography.ui(14.5f, FontWeight.Medium),
                color = palette.secondary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (detail != null || cost != null) {
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    detail?.let {
                        Text(
                            text = it,
                            style = typography.ui(12f),
                            color = palette.tertiary,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f, fill = false),
                        )
                    }
                    cost?.let {
                        Text(text = it, style = typography.mono(10.5f), color = palette.inkFaint, maxLines = 1)
                    }
                }
            }
        }
        Row(
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            end()
        }
    }
}

@Composable
internal fun SmallSheetAction(
    label: String,
    busy: Boolean = false,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(8.dp)
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            Modifier
                .defaultMinSize(minWidth = 52.dp, minHeight = 28.dp)
                .alpha(if (busy) 0.5f else 1f)
                .clip(shape)
                .border(1.dp, palette.borderStrong, shape)
                .clickable(enabled = !busy, onClick = onClick)
                .padding(horizontal = 10.dp),
    ) {
        if (busy) {
            CircularProgressIndicator(color = palette.ink, strokeWidth = 1.5.dp, modifier = Modifier.size(13.dp))
        } else {
            Text(text = label, style = SikemuxTheme.typography.ui(12.5f, FontWeight.Medium), color = palette.ink)
        }
    }
}
