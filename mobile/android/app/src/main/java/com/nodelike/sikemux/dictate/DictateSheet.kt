package com.nodelike.sikemux.dictate

import androidx.compose.animation.animateContentSize
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.ButtonKind
import com.nodelike.sikemux.design.LocalAnimationsActive
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.voice.ResolvedDictationTarget
import com.nodelike.sikemux.voice.SpeechStrip
import com.nodelike.sikemux.voice.formatVoiceElapsed

private val MAX_WIDTH = 480.dp
private val WAVE_HEIGHT = 40.dp
private val WORDS_MAX = 132.dp
private val Scrim = Color(0x9E09090B)

@Immutable
internal class DictateActions(
    val stop: () -> Unit,
    val discard: () -> Unit,
    val pick: (ResolvedDictationTarget) -> Unit,
    val retry: () -> Unit,
    val startAgain: () -> Unit,
    val unlock: () -> Unit,
    val allowMic: () -> Unit,
    val openMicSettings: () -> Unit,
    val openApp: () -> Unit,
    val close: () -> Unit,
)

@Composable
internal fun DictateSheet(
    state: DictateUiState,
    actions: DictateActions,
    still: Boolean = false,
) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxRadius.sheet)
    Box(
        contentAlignment = Alignment.BottomCenter,
        modifier = Modifier.fillMaxSize().background(Scrim).safeDrawingPadding().padding(SikemuxSpace.s2),
    ) {
        CompositionLocalProvider(LocalAnimationsActive provides (LocalAnimationsActive.current && !still)) {
            Column(
                verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3h),
                modifier =
                    Modifier
                        .widthIn(max = MAX_WIDTH)
                        .fillMaxWidth()
                        .clip(shape)
                        .background(palette.overlay)
                        .border(1.dp, palette.border, shape)
                        .then(if (SikemuxTheme.reducedMotion) Modifier else Modifier.animateContentSize())
                        .verticalScroll(rememberScrollState())
                        .padding(SikemuxSpace.s4),
            ) {
                when (val step = state.step) {
                    DictateStep.Starting, DictateStep.Recording, DictateStep.Finishing -> Listening(state)
                    DictateStep.HostAway -> HostAway(state)
                    else -> Message(step)
                }
                if (state.canRetarget) ProjectRow(state, actions.pick)
                Buttons(state.step, actions)
            }
        }
    }
}

@Composable
private fun Listening(state: DictateUiState) {
    val session = state.session
    val palette = SikemuxTheme.palette
    val finishing = state.step == DictateStep.Finishing
    Header(if (finishing) "Writing it up…" else "Recording…", formatVoiceElapsed(session.elapsedSec))
    SpeechStrip(
        levels = session.levels,
        listening = state.step == DictateStep.Recording,
        ink = if (finishing) palette.inkFaint else palette.secondary,
        modifier = Modifier.fillMaxWidth(),
        height = WAVE_HEIGHT,
    )
    when {
        !state.hidden && session.transcript.isNotBlank() -> HeardWords(session.transcript)
        session.connectingHost -> Note("${connectingTo(state)} Your words are being saved.")
    }
    if (session.bufferTruncated) Note("Only the last 2 minutes are kept until the host answers.")
}

@Composable
private fun Header(
    title: String,
    time: String?,
) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween,
        modifier = Modifier.fillMaxWidth(),
    ) {
        Text(
            text = title,
            style = SikemuxTheme.typography.ui(16f, FontWeight.Medium),
            color = SikemuxTheme.palette.ink,
            modifier = Modifier.weight(1f).semantics { liveRegion = LiveRegionMode.Polite },
        )
        if (time != null) {
            Text(text = time, style = SikemuxTheme.typography.mono(14f), color = SikemuxTheme.palette.secondary)
        }
    }
}

@Composable
private fun HeardWords(words: String) {
    val scroll = rememberScrollState()
    LaunchedEffect(words, scroll.maxValue) { scroll.scrollTo(scroll.maxValue) }
    Text(
        text = words,
        style = SikemuxTheme.typography.ui(15f),
        color = SikemuxTheme.palette.tertiary,
        modifier = Modifier.fillMaxWidth().heightIn(max = WORDS_MAX).verticalScroll(scroll),
    )
}

@Composable
private fun Note(text: String) {
    Text(text = text, style = SikemuxTheme.typography.ui(13.5f), color = SikemuxTheme.palette.tertiary)
}

@Composable
private fun HostAway(state: DictateUiState) {
    val host = state.shownHost() ?: "the host"
    val held = state.session.retryPending
    val refusal = held?.takeIf { it.refused }
    val title = if (refusal != null) "$host can't write this up" else "can't reach $host"
    Header(title.replaceFirstChar(Char::uppercase), held?.let { formatVoiceElapsed((it.durationMs / 1000).toInt()) })
    if (refusal != null && !state.hidden) Note(refusal.reason)
    val elsewhere = if (hasOtherHost(state)) " You can also pick a project on another host." else ""
    Note("Your recording is kept on this phone.$elsewhere")
}

private fun connectingTo(state: DictateUiState): String =
    state.shownHost()?.let {
        "Connecting to $it."
    } ?: "Connecting."

private fun DictateUiState.shownHost(): String? = target?.hostName?.takeIf { it.isNotBlank() && !hidden }

private fun hasOtherHost(state: DictateUiState): Boolean =
    state.canRetarget && state.projects.any { it.core != state.target?.core }

@Composable
private fun Message(step: DictateStep) {
    val (title, detail) =
        when (step) {
            is DictateStep.NeedsMic ->
                "Microphone is off" to
                    if (step.denied) {
                        "Turn it on for Sikemux in Android settings."
                    } else {
                        "Sikemux needs it to hear you."
                    }
            DictateStep.NoHost ->
                "No host to dictate to" to
                    "Sikemux needs a host with full access and at least one project."
            DictateStep.AwaitingUnlock -> "Unlock to review" to "Your words are ready. Unlock to see them in the chat."
            DictateStep.OpeningChat -> "Opening the chat…" to null
            is DictateStep.ChatFailed -> "Couldn't open the chat" to "${step.reason} Your words are kept."
            is DictateStep.Ended -> "Nothing to review" to step.reason
            else -> "" to null
        }
    Header(title, time = null)
    if (detail != null) Note(detail)
}

@Composable
private fun ProjectRow(
    state: DictateUiState,
    onPick: (ResolvedDictationTarget) -> Unit,
) {
    var open by rememberSaveable { mutableStateOf(false) }
    ProjectPill(
        target = state.target,
        open = open,
        enabled = state.projects.isNotEmpty(),
        onToggle = { open = !open },
    )
    if (open) {
        ProjectChoices(
            projects = state.projects,
            current = state.target,
            onPick = {
                open = false
                onPick(it)
            },
        )
    }
}

private data class SheetButton(
    val title: String,
    val onClick: () -> Unit,
)

@Composable
private fun Buttons(
    step: DictateStep,
    actions: DictateActions,
) {
    val discard = SheetButton("Discard", actions.discard)
    val close = SheetButton("Close", actions.close)
    val (second, first) =
        when (step) {
            DictateStep.Starting -> discard to null
            DictateStep.Recording -> discard to SheetButton("Stop & review", actions.stop)
            DictateStep.Finishing, DictateStep.OpeningChat -> discard to null
            DictateStep.HostAway, is DictateStep.ChatFailed -> discard to SheetButton("Try again", actions.retry)
            DictateStep.AwaitingUnlock -> discard to SheetButton("Retry unlock", actions.unlock)
            DictateStep.NoHost -> close to SheetButton("Open Sikemux", actions.openApp)
            is DictateStep.Ended -> close to SheetButton("Record again", actions.startAgain)
            is DictateStep.NeedsMic ->
                close to
                    if (step.denied) {
                        SheetButton("Open settings", actions.openMicSettings)
                    } else {
                        SheetButton("Allow microphone", actions.allowMic)
                    }
        }
    Row(horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2), modifier = Modifier.fillMaxWidth()) {
        ActionButton(second.title, second.onClick, Modifier.weight(1f), roomy = true)
        if (first != null) {
            ActionButton(first.title, first.onClick, Modifier.weight(2f), kind = ButtonKind.Primary, roomy = true)
        }
    }
}
