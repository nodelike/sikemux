package com.nodelike.sikemux.asks

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SectionLabel
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.home.formatClockShort

@Composable
internal fun StoryAllClearView(
    recent: List<DeckDecisionRecord>,
    snoozed: List<PendingAsk>,
    nextDeckAtMs: Long?,
    onUndoDecision: (DeckDecisionRecord) -> Unit,
    onOpenSnoozed: (PendingAsk) -> Unit,
    onUnsnooze: (PendingAsk) -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        modifier =
            modifier
                .fillMaxSize()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = SikemuxSpace.s4, vertical = SikemuxSpace.s6),
    ) {
        Spacer(modifier = Modifier.height(SikemuxSpace.s4))
        BrandMark(vector = PhoneIcons.CircleCheck, size = 34.dp, tint = palette.live)
        Text(text = "All clear", style = typography.ui(20f, FontWeight.SemiBold), color = palette.ink)
        val subtitle =
            buildString {
                if (recent.isNotEmpty()) {
                    append("${recent.size} handled this session.")
                } else {
                    append(CallWords.NOTHING_WAITS)
                }
                nextDeckAtMs?.let { append(" Next deck at ${formatClockShort(it)}.") }
            }
        Text(text = subtitle, style = typography.body, color = palette.secondary)
        if (recent.isNotEmpty()) {
            Column(modifier = Modifier.fillMaxWidth()) {
                SectionLabel(text = "Just handled")
                Spacer(modifier = Modifier.height(SikemuxSpace.s1h))
                Hairline(color = palette.border)
                recent.forEach { record ->
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
                        modifier =
                            Modifier
                                .fillMaxWidth()
                                .heightIn(min = 44.dp)
                                .padding(horizontal = 2.dp),
                    ) {
                        Text(
                            text = CallWords.title(record.call),
                            style = typography.ui(14f),
                            color = palette.ink,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f),
                        )
                        Text(
                            text = record.summary,
                            style = typography.ui(13.5f),
                            color = palette.tertiary,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f, fill = false),
                        )
                        if (record.undoable) {
                            Text(
                                text = "Undo",
                                style = typography.ui(13.5f),
                                color = palette.tertiary,
                                modifier =
                                    Modifier
                                        .clip(RoundedCornerShape(SikemuxRadius.chip))
                                        .clickable(role = Role.Button) { onUndoDecision(record) }
                                        .padding(horizontal = 4.dp, vertical = 6.dp),
                            )
                        }
                    }
                    Hairline(color = palette.border.copy(alpha = 0.6f))
                }
            }
        }
        if (snoozed.isNotEmpty()) {
            Column(verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h), modifier = Modifier.fillMaxWidth()) {
                SectionLabel(text = "Snoozed (${snoozed.size})")
                snoozed.forEach { ask ->
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
                        modifier =
                            Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(SikemuxRadius.row))
                                .background(palette.overlay)
                                .clickable(role = Role.Button) { onOpenSnoozed(ask) }
                                .padding(horizontal = SikemuxSpace.s3, vertical = SikemuxSpace.s2),
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = CallWords.title(ask.call),
                                style = typography.ui(14f),
                                color = palette.inkDim,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            ask.call.snoozedUntil?.let { until ->
                                Text(
                                    text = "Until ${formatClockShort(until)}",
                                    style = typography.meta,
                                    color = palette.tertiary,
                                )
                            }
                        }
                        UnsnoozeButton(onClick = { onUnsnooze(ask) })
                    }
                }
            }
        }
    }
}
