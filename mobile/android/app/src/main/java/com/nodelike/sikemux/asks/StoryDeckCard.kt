package com.nodelike.sikemux.asks

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.core.CallFront
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.core.placeAt
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.SikemuxMark
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme

@Composable
internal fun StoryDeckCardBody(
    hub: Hub,
    core: String,
    call: PersonCall,
    draft: CallDraft,
    crew: AskCrew,
    nowMs: Long,
    canAnswer: Boolean,
    hostFiles: HostFiles?,
    onStoryTap: (fraction: Float) -> Unit,
    onSelectOption: (String) -> Unit,
    onOpenSnooze: () -> Unit,
    onOpenChat: () -> Unit,
    onOpenAgent: (String) -> Unit,
    onOpenArtifact: (pageId: String, title: String) -> Unit,
    onOpenLink: (String) -> Unit,
    onTakeOverTab: () -> Unit,
    onOpenFrontTab: (CallFront.Tab) -> Unit,
) {
    val parsed = remember(call) { StoryDeckRules.parseQuestion(call) }
    val storyTap by rememberUpdatedState(onStoryTap)

    Box(modifier = Modifier.fillMaxSize()) {
        Column(
            verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
            modifier =
                Modifier
                    .fillMaxSize()
                    .pointerInput(Unit) {
                        detectTapGestures { offset -> storyTap(offset.x / size.width) }
                    }.verticalScroll(rememberScrollState())
                    .padding(horizontal = SikemuxSpace.s4, vertical = SikemuxSpace.s1),
        ) {
            if (WorkCallRules.isWorkCall(call)) {
                WorkCallCardBody(
                    core = core,
                    call = call,
                    crew = crew,
                    nowMs = nowMs,
                    canSnooze = canAnswer && !call.snoozed,
                    hostFiles = hostFiles,
                    onSnooze = onOpenSnooze,
                    onOpenArtifact = onOpenArtifact,
                    onOpenLink = onOpenLink,
                    onOpenAgent = onOpenAgent,
                )
            } else {
                val snapshots by hub.snapshots.collectAsState()
                val view = snapshots[core]?.view
                StoryDeckMetaRow(
                    call = call,
                    place = remember(view, call.project) { view?.placeAt(call.project) },
                    crew = crew,
                    nowMs = nowMs,
                    canSnooze = canAnswer && !call.snoozed,
                    onOpenChat = onOpenChat,
                    onSnooze = onOpenSnooze,
                )
                StoryDeckQuestion(parsed = parsed, crew = crew, onOpenLink = onOpenLink, onOpenAgent = onOpenAgent)
                if (heroShows(call)) {
                    StoryDeckHero(
                        hub = hub,
                        core = core,
                        call = call,
                        crew = crew,
                        explicitChoice = draft.explicitChosen,
                        canAnswer = canAnswer,
                        hostFiles = hostFiles,
                        onOpenArtifact = onOpenArtifact,
                        onTakeOverTab = onTakeOverTab,
                        onOpenFrontTab = onOpenFrontTab,
                        onOpenLink = onOpenLink,
                        onSelectOption = onSelectOption,
                    )
                }
                val context = remember(call, parsed) { StoryDeckRules.context(call, parsed) }
                val action = call.action?.trim()?.takeIf { it.isNotEmpty() }
                if (!context.isEmpty || action != null) {
                    StoryDeckContextBlock(
                        context = context,
                        action = action,
                        crew = crew,
                        onOpenLink = onOpenLink,
                        onOpenAgent = onOpenAgent,
                    )
                }
                if (call.options.isNotEmpty()) {
                    StoryDeckOptionsGroup(
                        call = call,
                        parsed = parsed,
                        draft = draft,
                        crew = crew,
                        onSelectOption = onSelectOption,
                    )
                }
            }
        }
    }
}

@Composable
private fun StoryDeckQuestion(
    parsed: StoryDeckQuestion,
    crew: AskCrew,
    onOpenLink: (String) -> Unit,
    onOpenAgent: (String) -> Unit,
) {
    val palette = SikemuxTheme.palette
    CallMarkdownText(
        raw = parsed.heading ?: parsed.body.orEmpty(),
        strong = palette.ink,
        style = SikemuxTheme.typography.ui(17.5f, FontWeight.SemiBold).copy(lineHeight = 23.sp),
        color = palette.ink,
        crew = crew,
        onOpenUrl = onOpenLink,
        onOpenAgent = onOpenAgent,
    )
}

@Composable
private fun StoryDeckOptionsGroup(
    call: PersonCall,
    parsed: StoryDeckQuestion,
    draft: CallDraft,
    crew: AskCrew,
    onSelectOption: (String) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(14.dp)
    val multi = call.multi == true
    val enabled = !draft.sending

    Column(
        modifier =
            Modifier
                .fillMaxWidth()
                .clip(shape)
                .background(palette.composer)
                .border(1.dp, palette.border, shape),
    ) {
        call.options.forEachIndexed { index, option ->
            if (index > 0) Hairline(color = palette.border)
            StoryDeckOptionRow(
                label = "${StoryDeckRules.optionLetter(index)} · ${option.label.trim()}",
                detail = remember(option, call.pick, parsed) { StoryDeckRules.detail(option, call, parsed) },
                chosen = option.id in draft.explicitChosen,
                picked = option.id == call.pick,
                multi = multi,
                enabled = enabled,
                crew = crew,
                onChoose = { onSelectOption(option.id) },
            )
        }
    }
}

// Only the radio marks the chosen row.
@Composable
private fun StoryDeckOptionRow(
    label: String,
    detail: String?,
    chosen: Boolean,
    picked: Boolean,
    multi: Boolean,
    enabled: Boolean,
    crew: AskCrew,
    onChoose: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Column(
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s0),
        modifier =
            Modifier
                .fillMaxWidth()
                .heightIn(min = 44.dp)
                .clickable(enabled = enabled, role = if (multi) Role.Checkbox else Role.RadioButton, onClick = onChoose)
                .padding(horizontal = 12.dp, vertical = 10.dp),
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.Top) {
            CallChoiceMark(chosen = chosen, multi = multi, modifier = Modifier.padding(top = 1.dp))
            Text(
                text = label,
                style = typography.ui(14.5f).copy(lineHeight = 20.sp),
                color = palette.ink,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            if (picked) {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    modifier =
                        Modifier
                            .clip(RoundedCornerShape(SikemuxRadius.chip))
                            .background(palette.accentSoft)
                            .padding(horizontal = 6.dp, vertical = 2.dp),
                ) {
                    SikemuxMark(size = 10.dp, tint = palette.accent)
                    Text(text = CallWords.PICK, style = typography.chip, color = palette.accent)
                }
            }
        }
        if (detail != null) {
            CallMarkdownText(
                raw = detail,
                strong = palette.secondary,
                style = typography.ui(12.5f).copy(lineHeight = 17.sp),
                color = palette.tertiary,
                crew = crew,
                modifier = Modifier.padding(start = 28.dp),
            )
        }
    }
}
