package com.nodelike.sikemux.asks

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.CallKind
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import kotlin.math.abs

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
    swipeOffset: Float,
    swipeAllowedRight: Boolean,
    onSelectOption: (String) -> Unit,
    onCommitPrimary: () -> Unit,
    onReleasedHoldEarly: () -> Unit,
    onOpenWhy: () -> Unit,
    onOpenSnooze: () -> Unit,
    onOpenChat: () -> Unit,
    onOpenAgent: (String) -> Unit,
    onOpenArtifact: (pageId: String, title: String) -> Unit,
    onOpenLink: (String) -> Unit,
    onTakeOverTab: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxRadius.card)
    val borderTint = swipeBorderTint(swipeOffset, swipeAllowedRight)

    Box(
        modifier =
            Modifier
                .fillMaxSize()
                .clip(shape)
                .background(palette.overlay)
                .border(1.dp, borderTint, shape),
    ) {
        Column(
            verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
            modifier =
                Modifier
                    .fillMaxSize()
                    .verticalScroll(rememberScrollState())
                    .padding(SikemuxSpace.s3h),
        ) {
            StoryDeckMetaRow(
                call = call,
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
                explicitChoice = draft.explicitChosen,
                canAnswer = canAnswer,
                hostFiles = hostFiles,
                onOpenArtifact = onOpenArtifact,
                onTakeOverTab = onTakeOverTab,
                onOpenLink = onOpenLink,
                onSelectOption = onSelectOption,
            )
            StoryDeckQuestionSection(
                call = call,
                crew = crew,
                onOpenLink = onOpenLink,
                onOpenAgent = onOpenAgent,
                onOpenWhy = onOpenWhy,
            )
            StoryDeckOptionsAndPrimary(
                core = core,
                call = call,
                draft = draft,
                crew = crew,
                canAnswer = canAnswer,
                onSelectOption = onSelectOption,
                onCommitPrimary = onCommitPrimary,
                onReleasedHoldEarly = onReleasedHoldEarly,
                onOpenLink = onOpenLink,
                onOpenAgent = onOpenAgent,
            )
            Spacer(modifier = Modifier.padding(bottom = SikemuxSpace.s1))
        }
        SwipeStampOverlay(swipeOffset = swipeOffset, swipeAllowedRight = swipeAllowedRight)
    }
}

@Composable
private fun StoryDeckQuestionSection(
    call: PersonCall,
    crew: AskCrew,
    onOpenLink: (String) -> Unit,
    onOpenAgent: (String) -> Unit,
    onOpenWhy: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val (headline, rest) = remember(call) { CallWords.questionLines(call) }
    Column(verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s1)) {
        CallMarkdownText(
            raw = headline,
            strong = palette.ink,
            style = typography.ui(20f, FontWeight.SemiBold),
            color = palette.ink,
            crew = crew,
            onOpenUrl = onOpenLink,
            onOpenAgent = onOpenAgent,
        )
        rest.take(2).forEach { line ->
            CallMarkdownText(
                raw = line,
                strong = palette.ink,
                style = typography.ui(14.5f),
                color = palette.secondary,
                crew = crew,
                onOpenUrl = onOpenLink,
                onOpenAgent = onOpenAgent,
            )
        }
    }
    if (StoryDeckRules.hasWhyContent(call)) {
        Row(horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2)) {
            Text(
                text = if (call.against != null) "Why and against" else "Why it came up",
                style = typography.ui(12.5f, FontWeight.Medium),
                color = palette.secondary,
                modifier =
                    Modifier
                        .clip(RoundedCornerShape(SikemuxRadius.chip))
                        .background(palette.raised)
                        .border(1.dp, palette.border, RoundedCornerShape(SikemuxRadius.chip))
                        .clickable(role = Role.Button) {
                            Haptics.select()
                            onOpenWhy()
                        }.padding(horizontal = SikemuxSpace.s2h, vertical = SikemuxSpace.s1),
            )
        }
    }
}

@Composable
private fun StoryDeckOptionsAndPrimary(
    core: String,
    call: PersonCall,
    draft: CallDraft,
    crew: AskCrew,
    canAnswer: Boolean,
    onSelectOption: (String) -> Unit,
    onCommitPrimary: () -> Unit,
    onReleasedHoldEarly: () -> Unit,
    onOpenLink: (String) -> Unit,
    onOpenAgent: (String) -> Unit,
) {
    if (call.kind != CallKind.LOOK && call.options.isNotEmpty()) {
        Column(verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2)) {
            call.options.forEach { option ->
                CallOptionTile(
                    core = core,
                    option = option,
                    chosen = option.id in draft.explicitChosen,
                    picked = option.id == call.pick,
                    multi = call.multi == true,
                    enabled = !draft.sending,
                    crew = crew,
                    onOpenLink = onOpenLink,
                    onOpenAgent = onOpenAgent,
                    hostFiles = null,
                    onChoose = { onSelectOption(option.id) },
                )
            }
        }
    }
    val hasPrimaryAction = call.kind == CallKind.LOOK || call.kind == CallKind.DO || call.options.isNotEmpty()
    if (!hasPrimaryAction) return
    val primaryOption =
        remember(call, draft.explicitChosen) { StoryDeckRules.primaryOption(call, draft.explicitChosen) }
    val holdRequired = remember(call, primaryOption) { StoryDeckRules.requiresHoldToConfirm(call, primaryOption?.id) }
    val primaryLabel =
        remember(call, draft.explicitChosen) { StoryDeckRules.primaryActionLabel(call, draft.explicitChosen) }
    val needsReason =
        call.kind == CallKind.DO &&
            CallWords.NOT_DOING_ID in draft.explicitChosen &&
            draft.typed.isBlank()
    StoryPrimaryActionButton(
        label = primaryLabel,
        holdRequired = holdRequired,
        enabled = canAnswer && !draft.sending && !needsReason,
        onCommit = onCommitPrimary,
        onReleasedEarly = onReleasedHoldEarly,
    )
}

@Composable
private fun BoxScope.SwipeStampOverlay(
    swipeOffset: Float,
    swipeAllowedRight: Boolean,
) {
    if (abs(swipeOffset) <= 48f) return
    val palette = SikemuxTheme.palette
    val stampText =
        when {
            swipeOffset > 0f && swipeAllowedRight -> "Approve"
            swipeOffset > 0f -> "Hold to approve"
            else -> "Later"
        }
    val stampColor =
        when {
            swipeOffset > 0f && swipeAllowedRight -> palette.live
            swipeOffset > 0f -> palette.warn
            else -> palette.accent
        }
    Text(
        text = stampText,
        style = SikemuxTheme.typography.ui(13f, FontWeight.SemiBold),
        color = stampColor,
        modifier =
            Modifier
                .align(if (swipeOffset > 0f) Alignment.TopStart else Alignment.TopEnd)
                .padding(SikemuxSpace.s3)
                .clip(RoundedCornerShape(SikemuxRadius.chip))
                .background(palette.ground.copy(alpha = 0.92f))
                .border(1.dp, stampColor, RoundedCornerShape(SikemuxRadius.chip))
                .padding(horizontal = SikemuxSpace.s2h, vertical = SikemuxSpace.s1),
    )
}

@Composable
private fun swipeBorderTint(
    swipeOffset: Float,
    swipeAllowedRight: Boolean,
): Color {
    val palette = SikemuxTheme.palette
    return when {
        swipeOffset > 40f && swipeAllowedRight -> palette.live
        swipeOffset > 40f && !swipeAllowedRight -> palette.warn
        swipeOffset < -40f -> palette.accent
        else -> palette.border
    }
}
