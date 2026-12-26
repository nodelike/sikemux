package com.nodelike.sikemux.voice

import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.keyframes
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.LocalAnimationsActive
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

/** The line over the composer's box that says what happens to the words spoken into it. */
@Composable
fun DictationPromise(dictation: DictationSession) {
    val voice = LocalVoiceStore.current ?: return
    if (!voice.shown().config.cleanupDictation) return
    val palette = SikemuxTheme.palette
    val cleaning = dictation.phase == DictationPhase.CLEANING
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp, Alignment.CenterHorizontally),
        modifier = Modifier.fillMaxWidth().padding(bottom = SikemuxSpace.s2),
    ) {
        BrandMark(PhoneIcons.Sparkle, size = 12.dp, tint = palette.accent)
        Text(
            text = "Cleaning up with your team's words" + if (cleaning) "…" else "",
            style = SikemuxTheme.typography.ui(11.5f),
            color = palette.tertiary,
        )
    }
}

/** What the composer's box holds while words are spoken into it: the draft growing, and one row to end it. */
@Composable
fun ComposerDictation(
    dictation: DictationSession,
    kept: String,
    canSend: Boolean,
) {
    val voice = LocalVoiceStore.current ?: return
    val haptics = LocalHaptics.current
    val palette = SikemuxTheme.palette
    val cleaning = dictation.phase == DictationPhase.CLEANING
    Words(kept = kept, heard = dictation.transcript, cleaning = cleaning)
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        modifier = Modifier.fillMaxWidth().padding(top = SikemuxSpace.s1),
    ) {
        RowButton(
            icon = PhoneIcons.Close,
            label = "Discard dictation",
            tint = palette.inkDim,
            onClick = {
                haptics.askDeny()
                voice.cancelDictation()
            },
        )
        SpeechStrip(
            levels = dictation.levels,
            listening = !cleaning,
            ink = palette.secondary,
            modifier = Modifier.weight(1f).alpha(if (cleaning) 0.4f else 1f),
        )
        Text(
            text = formatVoiceElapsed(dictation.elapsedSec),
            style = SikemuxTheme.typography.mono(11.5f),
            color = palette.tertiary,
            textAlign = TextAlign.End,
            modifier = Modifier.widthIn(min = 30.dp).padding(end = 2.dp),
        )
        RowButton(
            icon = PhoneIcons.Check,
            label = "Keep to edit",
            tint = palette.ink,
            fill = palette.raised,
            edge = palette.borderStrong,
            enabled = !cleaning,
            dimmed = 0.4f,
            onClick = {
                haptics.select()
                voice.stopDictation(sendImmediately = false)
            },
        )
        if (canSend) {
            RowButton(
                icon = PhoneIcons.ArrowUp,
                label = "Send now",
                tint = palette.ground,
                fill = palette.ink,
                enabled = !cleaning,
                dimmed = 0.28f,
                onClick = {
                    haptics.askApprove()
                    voice.stopDictation(sendImmediately = true)
                },
            )
        }
    }
}

// The draft as it was in full ink, what is heard after it quieter, and the newest line always in sight.
@Composable
private fun Words(
    kept: String,
    heard: String,
    cleaning: Boolean,
) {
    val palette = SikemuxTheme.palette
    val scroll = rememberScrollState()
    val asks = if (cleaning) "Finishing transcript…" else "Speak naturally…"
    val empty = kept.isBlank() && heard.isBlank()
    val words =
        remember(kept, heard, palette) {
            buildAnnotatedString {
                append(kept)
                withStyle(SpanStyle(color = palette.tertiary)) { append(spaced(kept, heard)) }
            }
        }
    var layout by remember { mutableStateOf<TextLayoutResult?>(null) }
    val caretShown = blink(!cleaning)
    LaunchedEffect(scroll.maxValue) { scroll.scrollTo(scroll.maxValue) }
    Box(
        Modifier
            .fillMaxWidth()
            .heightIn(max = 160.dp)
            .verticalScroll(scroll)
            .padding(horizontal = 8.dp, vertical = 12.dp),
    ) {
        Text(
            text = if (empty) buildAnnotatedString { append(asks) } else words,
            style = SikemuxTheme.typography.ui(14.5f).copy(lineHeight = 20.sp),
            color = if (empty) palette.inkFaint else palette.ink,
            onTextLayout = { layout = it },
            modifier =
                Modifier
                    .fillMaxWidth()
                    .heightIn(min = 40.dp)
                    .drawWithContent {
                        drawContent()
                        val laid = layout ?: return@drawWithContent
                        val at = laid.getCursorRect(if (empty) 0 else laid.layoutInput.text.length)
                        val inset = at.height * 0.1f
                        drawRect(
                            color = palette.accent,
                            topLeft = Offset(at.left + if (empty) -2.dp.toPx() else 1.dp.toPx(), at.top + inset),
                            size = Size(2.dp.toPx(), at.height - inset * 2),
                            alpha = caretShown.value,
                        )
                    },
        )
    }
}

@Composable
private fun blink(blinks: Boolean): State<Float> {
    val moves = blinks && LocalAnimationsActive.current && !SikemuxTheme.reducedMotion
    if (!moves) return remember(blinks) { mutableStateOf(if (blinks) 1f else 0f) }
    return rememberInfiniteTransition(label = "dictationCaret").animateFloat(
        initialValue = 1f,
        targetValue = 1f,
        animationSpec =
            infiniteRepeatable(
                keyframes {
                    durationMillis = 1_000
                    1f at 500 using LinearEasing
                    0f at 520 using LinearEasing
                    0f at 980 using LinearEasing
                },
                RepeatMode.Restart,
            ),
        label = "dictationCaretAlpha",
    )
}

@Composable
private fun RowButton(
    icon: ImageVector,
    label: String,
    tint: Color,
    onClick: () -> Unit,
    fill: Color = Color.Transparent,
    edge: Color = Color.Transparent,
    enabled: Boolean = true,
    dimmed: Float = 1f,
) {
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            Modifier
                .size(34.dp)
                .alpha(if (enabled) 1f else dimmed)
                .clip(CircleShape)
                .background(fill)
                .border(1.dp, edge, CircleShape)
                .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
                .semantics { contentDescription = label },
    ) {
        BrandMark(icon, size = 16.dp, tint = tint)
    }
}

/** The words being spoken into this composer, if any are. */
@Composable
fun dictationIn(target: DictationTarget): DictationSession? =
    LocalVoiceStore.current
        ?.shown()
        ?.dictation
        ?.takeIf { it.active && it.target?.sameComposer(target) == true }

fun joinDictated(
    kept: String,
    heard: String,
): String = if (kept.isBlank()) heard else kept + spaced(kept, heard)

private fun spaced(
    kept: String,
    heard: String,
): String = if (kept.isEmpty() || kept.last().isWhitespace() || heard.isEmpty()) heard else " $heard"
