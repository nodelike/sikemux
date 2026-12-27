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
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.core.CallFront
import com.nodelike.sikemux.core.CallOption
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.core.placeAt
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxMark
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics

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
    onOpenWhy: () -> Unit,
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
                val hasTiles = StoryDeckRules.hasOptionTiles(call)
                StoryDeckQuestionSection(
                    parsed = parsed,
                    headlineOnly = hasTiles,
                    crew = crew,
                    onOpenLink = onOpenLink,
                    onOpenAgent = onOpenAgent,
                )
                if (hasTiles) {
                    StoryDeckOptionsGroup(
                        call = call,
                        draft = draft,
                        onSelectOption = onSelectOption,
                    )
                }
                if (StoryDeckRules.hasWhyContent(call, parsed)) {
                    StoryDeckWhyRow(
                        call = call,
                        parsed = parsed,
                        onOpenWhy = onOpenWhy,
                    )
                }
            }
        }
    }
}

@Composable
private fun StoryDeckQuestionSection(
    parsed: StoryDeckQuestion,
    headlineOnly: Boolean,
    crew: AskCrew,
    onOpenLink: (String) -> Unit,
    onOpenAgent: (String) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Column(verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s1)) {
        parsed.heading?.let { heading ->
            CallMarkdownText(
                raw = heading,
                strong = palette.ink,
                style = typography.ui(17.5f, FontWeight.SemiBold).copy(lineHeight = 22.sp),
                color = palette.ink,
                crew = crew,
                onOpenUrl = onOpenLink,
                onOpenAgent = onOpenAgent,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        }
        parsed.body?.takeUnless { headlineOnly && parsed.heading != null }?.let { body ->
            val hasHeading = parsed.heading != null
            CallMarkdownText(
                raw = body,
                strong = palette.ink,
                style =
                    if (hasHeading) {
                        typography.ui(13.5f).copy(lineHeight = 19.sp)
                    } else {
                        typography.ui(15.5f, FontWeight.SemiBold).copy(lineHeight = 21.sp)
                    },
                color = if (hasHeading) palette.secondary else palette.ink,
                crew = crew,
                onOpenUrl = onOpenLink,
                onOpenAgent = onOpenAgent,
                maxLines = if (hasHeading) 2 else 3,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun StoryDeckOptionsGroup(
    call: PersonCall,
    draft: CallDraft,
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
                letter = StoryDeckRules.optionLetter(index),
                option = option,
                chosen = option.id in draft.explicitChosen,
                picked = option.id == call.pick,
                multi = multi,
                enabled = enabled,
                onChoose = { onSelectOption(option.id) },
            )
        }
    }
}

@Composable
private fun StoryDeckOptionRow(
    letter: Char,
    option: CallOption,
    chosen: Boolean,
    picked: Boolean,
    multi: Boolean,
    enabled: Boolean,
    onChoose: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        horizontalArrangement = Arrangement.spacedBy(11.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .heightIn(min = 44.dp)
                .background(if (chosen) palette.selected else Color.Transparent)
                .clickable(enabled = enabled, role = if (multi) Role.Checkbox else Role.RadioButton, onClick = onChoose)
                .padding(horizontal = 12.dp, vertical = 9.dp),
    ) {
        CallChoiceMark(chosen = chosen, multi = multi)
        Text(
            text = "$letter · ${option.label.trim()}",
            style = typography.ui(14.5f).copy(lineHeight = 19.sp),
            color = palette.ink,
            maxLines = 1,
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
}

@Composable
private fun StoryDeckWhyRow(
    call: PersonCall,
    parsed: StoryDeckQuestion,
    onOpenWhy: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val preview = remember(call, parsed) { StoryDeckRules.whyPreview(call, parsed) }
    val tag = if (parsed.inlinePick != null || call.pick != null) "PICK" else "WHY"
    val tagColor = palette.live
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .heightIn(min = 34.dp)
                .clip(RoundedCornerShape(SikemuxRadius.control))
                .clickable(role = Role.Button) {
                    Haptics.select()
                    onOpenWhy()
                }.padding(horizontal = SikemuxSpace.s1, vertical = 6.dp),
    ) {
        Text(
            text = tag,
            style = typography.ui(11.5f, FontWeight.SemiBold),
            color = tagColor,
        )
        val fallback =
            if (call.against != null || parsed.inlineAgainst != null) "Why and against" else "Why it came up"
        Text(
            text = preview ?: fallback,
            style = typography.ui(13f),
            color = palette.tertiary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        BrandMark(vector = PhoneIcons.Chevron, size = 12.dp, tint = palette.tertiary)
    }
}
