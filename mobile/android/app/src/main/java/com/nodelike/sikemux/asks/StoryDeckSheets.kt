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
import com.nodelike.sikemux.core.CallKind
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.Hairline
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
    val parsed = remember(call) { StoryDeckRules.parseQuestion(call) }
    val pickOption = remember(call) { StoryDeckRules.pickOption(call) }

    SikemuxSheet(onDismissRequest = onDismiss) {
        Column(
            verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
            modifier =
                Modifier
                    .fillMaxWidth()
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = SikemuxSpace.s2, vertical = SikemuxSpace.s1),
        ) {
            val sheetTitle = (if (call.kind == CallKind.LOOK) null else pickOption?.label) ?: CallWords.title(call)
            Text(
                text = sheetTitle,
                style = typography.ui(17f, FontWeight.SemiBold),
                color = palette.ink,
            )
            val questionParagraphs = collectQuestionParagraphs(parsed, sheetTitle)
            if (questionParagraphs.isNotEmpty()) {
                StoryWhyMarkdownList(questionParagraphs, crew, onOpenLink, onOpenAgent)
            }
            val whyLines = collectWhyLines(call, parsed)
            if (whyLines.isNotEmpty()) {
                val isPick = call.kind != CallKind.LOOK && (call.pick != null || parsed.inlinePick != null)
                Text(
                    text = if (isPick) "WHY THIS PICK" else "WHY IT CAME UP",
                    style = typography.ui(11.5f, FontWeight.SemiBold),
                    color = palette.live,
                )
                StoryWhyMarkdownList(whyLines, crew, onOpenLink, onOpenAgent)
            }
            val againstLines = collectAgainstLines(call, parsed)
            if (againstLines.isNotEmpty()) {
                SectionLabel(text = "Against it")
                StoryWhyMarkdownList(againstLines, crew, onOpenLink, onOpenAgent)
            }
            if (call.options.size > 1) {
                SectionLabel(text = "Options")
                StoryWhyOptionsList(call, crew, onOpenLink, onOpenAgent)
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

private fun collectQuestionParagraphs(
    parsed: StoryDeckQuestion,
    pickLabel: String?,
): List<String> =
    buildList {
        parsed.heading?.takeIf { it.isNotBlank() && it != pickLabel }?.let(::add)
        parsed.body?.takeIf { it.isNotBlank() }?.let(::add)
        addAll(parsed.extraLines.filter { it.isNotBlank() })
    }

private fun collectWhyLines(
    call: PersonCall,
    parsed: StoryDeckQuestion,
): List<String> =
    buildList {
        parsed.inlinePick?.takeIf { it.isNotBlank() }?.let(::add)
        call.context?.takeIf { it.isNotBlank() }?.let(::add)
        call.brief?.let { brief ->
            listOf(brief.tried, brief.shows, brief.cannotUndo).filter { it.isNotBlank() }.forEach(::add)
        }
        call.evidence.orEmpty().forEach { if (it.what.isNotBlank()) add(it.what) }
    }.distinct()

private fun collectAgainstLines(
    call: PersonCall,
    parsed: StoryDeckQuestion,
): List<String> =
    listOfNotNull(
        parsed.inlineAgainst?.takeIf { it.isNotBlank() },
        call.against?.takeIf { it.isNotBlank() },
    ).distinct()

@Composable
private fun StoryWhyMarkdownList(
    lines: List<String>,
    crew: AskCrew,
    onOpenLink: (String) -> Unit,
    onOpenAgent: (String) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    SelectionContainer {
        Column(verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h)) {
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
}

@Composable
private fun StoryWhyOptionsList(
    call: PersonCall,
    crew: AskCrew,
    onOpenLink: (String) -> Unit,
    onOpenAgent: (String) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Column(verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h)) {
        call.options.forEachIndexed { index, option ->
            val detail = option.detail?.takeIf { it.isNotBlank() }
            val name = "${StoryDeckRules.optionLetter(index)} · ${option.label}"
            val line = if (detail != null) "**$name**: $detail" else "**$name**"
            CallMarkdownText(
                raw = line,
                strong = palette.ink,
                style = typography.ui(13.5f),
                color = palette.secondary,
                crew = crew,
                onOpenUrl = onOpenLink,
                onOpenAgent = onOpenAgent,
            )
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
