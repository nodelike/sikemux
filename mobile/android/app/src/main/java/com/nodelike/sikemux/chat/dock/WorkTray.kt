package com.nodelike.sikemux.chat.dock

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.StatusDot
import com.nodelike.sikemux.design.fadeScrollEdges
import com.nodelike.sikemux.design.rememberMinuteClockMs
import com.nodelike.sikemux.haptics.Haptics

private val LIST_FADE = 28.dp

// Half a row past the last whole one says there is more under it.
private val LIST_ROOM = DOCK_ROW * 5.5f
private val LIST_ROOM_UNDER_PERMISSION = DOCK_ROW * 3.5f

/** What else the dock holds right now, which decides how much room the lists take. */
@Immutable
data class DockMoment(
    val permission: Boolean,
    val calls: Boolean,
)

/** The agent whose chat the dock is in. */
@Immutable
data class DockAgent(
    val provider: String,
    val label: String,
)

/** What the dock's rows can do, and who they do it for. */
@Immutable
class DockActs(
    val agent: DockAgent,
    val canAct: Boolean,
    val stopping: Set<String>,
    val makerOf: (String) -> String,
    val canOpen: (Teammate) -> Boolean,
    val onOpenTeammate: (Teammate) -> Unit,
    val onOpenSubagent: (String) -> Unit,
    val onStop: (List<String>) -> Unit,
    // Nothing while the agent cannot take a message mid-turn.
    val onSteer: ((List<String>) -> Unit)?,
    val onDropQueued: (String) -> Unit,
    val onDropHandoff: () -> Unit,
)

// The person's own choice of list: one of them, none, or not made yet.
private const val FOLDED = "folded"

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun WorkTray(
    work: DockWork,
    acts: DockActs,
    moment: DockMoment,
) {
    var chosen by rememberSaveable { mutableStateOf<String?>(null) }
    var wholeTeam by rememberSaveable { mutableStateOf(false) }
    val focus = LocalFocusManager.current
    val typing = WindowInsets.isImeVisible
    val open = openSection(work.sections, chosen, moment.calls).takeIf { !typing }
    val choose = { section: DockSection? ->
        Haptics.treeFold(section != null)
        if (typing) focus.clearFocus()
        chosen = section?.name ?: FOLDED
    }

    Column(modifier = Modifier.fillMaxWidth()) {
        work.handoff?.let { HandoffRow(it, acts) }
        if (open != null) {
            if (work.handoff != null) Hairline(color = SikemuxTheme.palette.border)
            SectionHeader(open, work, acts, onFold = { choose(null) })
            key(open) {
                val scroll = rememberScrollState()
                Column(
                    modifier =
                        Modifier
                            .fillMaxWidth()
                            .heightIn(max = if (moment.permission) LIST_ROOM_UNDER_PERMISSION else LIST_ROOM)
                            .fadeScrollEdges(scroll, top = LIST_FADE, bottom = LIST_FADE)
                            .verticalScroll(scroll)
                            .padding(bottom = SikemuxSpace.s1),
                ) {
                    SectionRows(open, work, acts, wholeTeam, onWholeTeam = { wholeTeam = it })
                }
            }
        }
        val folded = work.sections.filter { it != open }
        if (folded.isNotEmpty()) {
            if (open != null || work.handoff != null) Hairline(color = SikemuxTheme.palette.border)
            CountLine(folded, work, alone = work.sections.size == 1, onOpen = choose)
        }
    }
}

// Calls wait on the person, so the lists stay folded under them until one is asked for.
private fun openSection(
    sections: List<DockSection>,
    chosen: String?,
    calls: Boolean,
): DockSection? =
    when (chosen) {
        FOLDED -> null
        null -> sections.firstOrNull().takeIf { !calls }
        else -> sections.firstOrNull { it.name == chosen } ?: sections.firstOrNull().takeIf { !calls }
    }

@Composable
private fun SectionRows(
    section: DockSection,
    work: DockWork,
    acts: DockActs,
    wholeTeam: Boolean,
    onWholeTeam: (Boolean) -> Unit,
) {
    when (section) {
        DockSection.TEAM -> TeamRows(work.teammates, acts, rememberMinuteClockMs(), wholeTeam, onWholeTeam)
        DockSection.RUNNING -> RunningRows(work, acts)
        DockSection.QUEUED -> QueuedRows(work.queued, work.mail, acts)
        DockSection.PLAN -> PlanRows(work.plan)
    }
}

@Composable
private fun SectionHeader(
    section: DockSection,
    work: DockWork,
    acts: DockActs,
    onFold: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .clickable(onClickLabel = "Fold", role = Role.Button, onClick = onFold)
                .heightIn(min = DOCK_ROW)
                .padding(start = SikemuxSpace.s3),
    ) {
        SectionIcon(section, work)
        SectionWords(section, work)
        Spacer(modifier = Modifier.weight(1f))
        when (section) {
            DockSection.RUNNING -> {
                val left = work.stoppable.filter { it !in acts.stopping }
                if (acts.canAct && left.size > 1) {
                    DockAction("Stop all", quiet = true, onClick = { acts.onStop(left) })
                }
            }
            DockSection.QUEUED ->
                if (acts.onSteer != null && work.queued.size > 1) {
                    DockAction("Steer all", quiet = true, onClick = { acts.onSteer(work.queued.map { it.id }) })
                }
            else -> Unit
        }
        FoldArrow(open = true)
    }
}

// Every list that is folded away, as its icon and how much is in it.
@Composable
private fun CountLine(
    sections: List<DockSection>,
    work: DockWork,
    alone: Boolean,
    onOpen: (DockSection) -> Unit,
) {
    Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.fillMaxWidth().height(DOCK_TOUCH)) {
        sections.forEachIndexed { index, section ->
            Row(
                horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
                verticalAlignment = Alignment.CenterVertically,
                modifier =
                    Modifier
                        .then(if (alone) Modifier.weight(1f) else Modifier)
                        .clickable(onClickLabel = "Open", role = Role.Button) { onOpen(section) }
                        .defaultMinSize(minWidth = DOCK_TOUCH, minHeight = DOCK_TOUCH)
                        .padding(start = if (index == 0) SikemuxSpace.s3 else SikemuxSpace.s2h, end = SikemuxSpace.s2h)
                        .semantics(mergeDescendants = true) {},
            ) {
                SectionIcon(section, work)
                if (alone) SectionWords(section, work) else SectionCount(section, work)
            }
        }
        if (!alone) Spacer(modifier = Modifier.weight(1f))
        Box(
            modifier =
                Modifier
                    .clickable(onClickLabel = "Open", role = Role.Button) { onOpen(sections.first()) }
                    .clearAndSetSemantics {},
        ) { FoldArrow(open = false) }
    }
}

@Composable
private fun FoldArrow(open: Boolean) {
    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier.size(width = DOCK_TOUCH, height = if (open) DOCK_ROW else DOCK_TOUCH),
    ) {
        BrandMark(
            vector = PhoneIcons.Chevron,
            size = 12.dp,
            tint = SikemuxTheme.palette.tertiary,
            modifier = Modifier.rotate(if (open) 90f else -90f),
        )
    }
}

@Composable
private fun SectionIcon(
    section: DockSection,
    work: DockWork,
) {
    val palette = SikemuxTheme.palette
    val icon =
        when (section) {
            DockSection.TEAM -> PhoneIcons.Users
            DockSection.RUNNING -> PhoneIcons.Agents
            DockSection.QUEUED -> PhoneIcons.Clock
            DockSection.PLAN -> PhoneIcons.ListTodo
        }
    val going = section == DockSection.RUNNING && work.runningNow
    BrandMark(vector = icon, size = 14.dp, tint = if (going) palette.live else palette.tertiary)
}

@Composable
private fun SectionCount(
    section: DockSection,
    work: DockWork,
) {
    val count = if (section == DockSection.PLAN) "${work.planDone}/${work.plan.size}" else "${work.count(section)}"
    val spoken = sectionName(section, work.count(section))
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.semantics { contentDescription = "$count $spoken" },
    ) {
        WordsText(count, strong = true)
        if (section == DockSection.TEAM && work.needYou > 0) {
            StatusDot(color = SikemuxTheme.palette.warn, size = 6.dp)
            WordsText("${work.needYou}", strong = true, amber = true)
        }
    }
}

@Composable
private fun SectionWords(
    section: DockSection,
    work: DockWork,
) {
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (section == DockSection.PLAN) {
            WordsText("Plan")
            WordsText("${work.planDone} of ${work.plan.size}", strong = true)
        } else {
            WordsText("${work.count(section)}", strong = true)
            WordsText(sectionName(section, work.count(section)))
        }
        if (section == DockSection.TEAM && work.needYou > 0) {
            WordsText(
                if (work.needYou == 1) "1 needs you" else "${work.needYou} need you",
                strong = true,
                amber = true,
                modifier = Modifier.padding(start = SikemuxSpace.s1),
            )
        }
    }
}

private fun sectionName(
    section: DockSection,
    count: Int,
): String =
    when (section) {
        DockSection.TEAM -> if (count == 1) "teammate" else "teammates"
        DockSection.RUNNING -> "running"
        DockSection.QUEUED -> "queued"
        DockSection.PLAN -> "plan steps done"
    }

@Composable
private fun WordsText(
    text: String,
    modifier: Modifier = Modifier,
    strong: Boolean = false,
    amber: Boolean = false,
) {
    val palette = SikemuxTheme.palette
    Text(
        text = text,
        style =
            SikemuxTheme.typography
                .ui(13f, if (strong) FontWeight.Medium else FontWeight.Normal)
                .copy(fontFeatureSettings = "tnum"),
        color =
            when {
                amber -> palette.warn
                strong -> palette.secondary
                else -> palette.tertiary
            },
        maxLines = 1,
        modifier = modifier,
    )
}
