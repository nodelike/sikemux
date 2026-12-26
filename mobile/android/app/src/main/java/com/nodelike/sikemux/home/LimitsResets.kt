package com.nodelike.sikemux.home

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.layout
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.LimitAccount
import com.nodelike.sikemux.core.LimitReset
import com.nodelike.sikemux.core.ResetKind
import com.nodelike.sikemux.core.limitDay
import com.nodelike.sikemux.core.shortName
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxChip
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.WorkingSquares
import com.nodelike.sikemux.haptics.LocalHaptics

private const val DAY_MS = 86_400_000L
private const val SOON_DAYS = 7
private const val LATER_DAYS = 31

/** Past the sheet's own foot, which clips what is over. */
private val BAND_OVERRUN = 200.dp

/** Draws a full-width line or band past the sheet's side padding. */
internal fun Modifier.bleedAcrossSheet(): Modifier =
    layout { measurable, constraints ->
        val side = SikemuxSpace.s4.roundToPx()
        val width = constraints.maxWidth + side * 2
        val placed = measurable.measure(constraints.copy(minWidth = width, maxWidth = width))
        layout(constraints.maxWidth, placed.height) { placed.place(-side, 0) }
    }

/** The resets an account has left, on a ground of their own at the foot of its page. */
@Composable
internal fun LimitsResets(
    account: LimitAccount,
    reset: LimitReset?,
    resetBusy: Boolean,
    nowMs: Long,
    actions: LimitsAccountActions,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    LaunchedEffect(reset?.stage == LimitReset.Stage.Done) {
        if (reset?.stage == LimitReset.Stage.Done) haptics.streamDone()
    }
    Column(
        modifier =
            Modifier
                .fillMaxWidth()
                .drawBehind {
                    val side = SikemuxSpace.s4.toPx()
                    drawRect(
                        color = palette.sunken,
                        topLeft = Offset(-side, 0f),
                        size = Size(size.width + side * 2, size.height + BAND_OVERRUN.toPx()),
                    )
                },
    ) {
        Hairline(modifier = Modifier.bleedAcrossSheet())
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.fillMaxWidth().padding(top = SikemuxSpace.s3h, bottom = SikemuxSpace.s1),
        ) {
            LimitCaps("RESETS", Modifier.weight(1f), align = TextAlign.Start)
            Text(
                text = "${account.usage.usage?.resets?.left ?: 0} left",
                style = SikemuxTheme.typography.ui(12f),
                color = palette.tertiary,
            )
        }
        account.resets.forEach { kind ->
            val pressed = reset?.takeIf { it.kind == kind.label }
            val failed = (pressed?.stage as? LimitReset.Stage.Failed)?.why
            if (pressed != null && failed == null) {
                ResetStage(pressed, actions.onUndo)
            } else {
                ResetRow(kind, failed, nowMs) {
                    if (kind.usable == false) {
                        Text("Not yet", style = SikemuxTheme.typography.ui(13f), color = palette.tertiary)
                    } else if (account.canReset) {
                        SikemuxChip(
                            title = "Use",
                            enabled = !resetBusy,
                            onClick = {
                                haptics.select()
                                actions.onUse(kind)
                            },
                            modifier = Modifier.semantics { contentDescription = "Use a ${kind.shortName} reset" },
                        )
                    }
                }
            }
        }
        // The kind it spent may be gone from the list by the time it is done.
        if (reset?.stage == LimitReset.Stage.Done && account.resets.none { it.label == reset.kind }) {
            ResetStage(reset, actions.onUndo)
        }
    }
}

@Composable
private fun ResetRow(
    kind: ResetKind,
    failed: String?,
    nowMs: Long,
    trailing: @Composable () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val left = "${kind.left} left"
    BandRow {
        TwoLines(
            title = "${kind.shortName} reset",
            note = failed ?: kind.useBy?.let { "$left · until ${limitDay(it)}" } ?: left,
            noteInk = if (failed != null) palette.danger else expiryInk(kind.useBy, nowMs),
            modifier = Modifier.weight(1f),
        )
        trailing()
    }
}

@Composable
private fun expiryInk(
    useBy: Long?,
    nowMs: Long,
): Color {
    val palette = SikemuxTheme.palette
    val days = useBy?.let { (it - nowMs) / DAY_MS }
    return when {
        days == null || days >= LATER_DAYS -> palette.tertiary
        days < SOON_DAYS -> palette.danger
        else -> palette.warn
    }
}

/** A reset under way, in the place of its row. */
@Composable
private fun ResetStage(
    reset: LimitReset,
    onUndo: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current
    BandRow {
        when (val stage = reset.stage) {
            is LimitReset.Stage.Held -> {
                TwoLines(
                    title = reset.what?.let { "Resetting $it to 0%" } ?: "Resetting every used-up limit",
                    note = "in ${stage.left}s, then it cannot be taken back",
                    noteInk = palette.tertiary,
                    modifier = Modifier.weight(1f),
                )
                SikemuxChip(
                    title = "Undo",
                    onClick = {
                        haptics.select()
                        onUndo()
                    },
                )
            }
            LimitReset.Stage.Sending -> {
                WorkingSquares()
                Text("Sending the reset…", style = typography.ui(14f), color = palette.secondary)
            }
            LimitReset.Stage.Done -> {
                BrandMark(vector = PhoneIcons.Check, size = 15.dp, tint = palette.live)
                Text(
                    text =
                        reset.what?.let { "${it.replaceFirstChar(Char::uppercase)} is back to 0%" }
                            ?: "Every used-up limit is back to 0%",
                    style = typography.ui(14f, FontWeight.Medium),
                    color = palette.ink,
                )
            }
            is LimitReset.Stage.Failed -> Unit
        }
    }
}

@Composable
private fun BandRow(content: @Composable RowScope.() -> Unit) {
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().defaultMinSize(minHeight = 52.dp),
        content = content,
    )
}

@Composable
private fun TwoLines(
    title: String,
    note: String,
    noteInk: Color,
    modifier: Modifier = Modifier,
) {
    val typography = SikemuxTheme.typography
    Column(verticalArrangement = Arrangement.spacedBy(1.dp), modifier = modifier) {
        Text(text = title, style = typography.ui(14f, FontWeight.Medium), color = SikemuxTheme.palette.ink)
        Text(text = note, style = typography.ui(12f).copy(fontFeatureSettings = "tnum"), color = noteInk)
    }
}
