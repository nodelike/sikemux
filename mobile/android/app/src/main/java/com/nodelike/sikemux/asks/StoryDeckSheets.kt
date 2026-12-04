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
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SectionLabel
import com.nodelike.sikemux.design.SikemuxChip
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.home.formatClockShort

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun StoryWhySheet(
    call: PersonCall,
    crew: AskCrew,
    onOpenLink: (String) -> Unit,
    onOpenAgent: (String) -> Unit,
    onOpenArtifact: (pageId: String, title: String) -> Unit,
    onDismiss: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val pages = remember(call.page, call.morePages) { CallWords.pages(call) }

    SikemuxSheet(onDismissRequest = onDismiss) {
        Column(
            verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
            modifier =
                Modifier
                    .fillMaxWidth()
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = SikemuxSpace.s2, vertical = SikemuxSpace.s1),
        ) {
            Text(text = "Why it came up", style = typography.ui(17f, FontWeight.SemiBold), color = palette.ink)
            val lines =
                buildList {
                    call.context?.takeIf { it.isNotBlank() }?.let(::add)
                    call.brief?.let { brief ->
                        listOf(brief.tried, brief.shows, brief.cannotUndo).filter { it.isNotBlank() }.forEach(::add)
                    }
                    call.evidence.orEmpty().forEach { if (it.what.isNotBlank()) add(it.what) }
                }
            SelectionContainer {
                Column(verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2)) {
                    lines.forEach { line ->
                        CallMarkdownText(
                            raw = line,
                            strong = palette.ink,
                            style = typography.ui(14f),
                            color = palette.secondary,
                            crew = crew,
                            onOpenUrl = onOpenLink,
                            onOpenAgent = onOpenAgent,
                        )
                    }
                }
            }
            call.against?.takeIf { it.isNotBlank() }?.let { against ->
                SectionLabel(text = CallWords.AGAINST_IT)
                CallMarkdownText(
                    raw = against,
                    strong = palette.ink,
                    style = typography.ui(14f),
                    color = palette.secondary,
                    crew = crew,
                    onOpenUrl = onOpenLink,
                    onOpenAgent = onOpenAgent,
                )
            }
            call.action?.takeIf { it.isNotBlank() }?.let { action ->
                SectionLabel(text = CallWords.WHAT_RUNS)
                SelectionContainer {
                    Text(
                        text = action,
                        style = typography.mono(12.5f),
                        color = palette.ink,
                        modifier =
                            Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(SikemuxRadius.control))
                                .background(palette.sunken)
                                .padding(SikemuxSpace.s3),
                    )
                }
            }
            pages.firstOrNull()?.let { page ->
                SikemuxChip(
                    title = "Open full artifact: ${CallWords.artifactTitle(page)}",
                    primary = true,
                    onClick = {
                        onDismiss()
                        onOpenArtifact(page.id, CallWords.artifactTitle(page))
                    },
                )
            }
        }
    }
}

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
            Column(verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2), modifier = Modifier.fillMaxWidth()) {
                SectionLabel(text = "Just handled")
                recent.forEach { record ->
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
                        modifier =
                            Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(SikemuxRadius.row))
                                .background(palette.overlay)
                                .border(1.dp, palette.border, RoundedCornerShape(SikemuxRadius.row))
                                .padding(horizontal = SikemuxSpace.s3, vertical = SikemuxSpace.s2h),
                    ) {
                        Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                            Text(
                                text = CallWords.title(record.call),
                                style = typography.ui(14f, FontWeight.Medium),
                                color = palette.ink,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Text(
                                text = record.summary,
                                style = typography.meta,
                                color = palette.tertiary,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                        if (record.undoable) {
                            SikemuxChip(title = "Undo", onClick = { onUndoDecision(record) })
                        }
                    }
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
