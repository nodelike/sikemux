package com.nodelike.sikemux.asks

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.CallKind
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.core.formatAgeShort
import com.nodelike.sikemux.design.AgentInlinePill
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SectionLabel
import com.nodelike.sikemux.design.SikemuxChip
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics

@Composable
fun CallBody(
    core: String,
    call: PersonCall,
    draft: CallDraft,
    seen: Boolean,
    canAnswer: Boolean,
    hasNext: Boolean,
    nowMs: Long,
    onDraft: ((CallDraft) -> CallDraft) -> Unit,
    onGo: () -> Unit,
    onNext: () -> Unit,
    onOpenChat: () -> Unit,
    onOpenLink: (String) -> Unit,
    modifier: Modifier = Modifier,
    crew: AskCrew = AskCrew.Empty,
    onOpenAgent: (String) -> Unit = {},
    onOpenArtifact: (pageId: String, title: String) -> Unit = { _, _ -> },
    hostFiles: HostFiles? = null,
) {
    val palette = SikemuxTheme.palette
    val chosen = draft.chosen(call)
    Column(modifier = modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s4)) {
        CallWho(call, crew, nowMs, onOpenChat)
        QuestionLines(call, crew, onOpenLink, onOpenAgent)
        call.link?.let { link ->
            CallLinkTile(link) {
                onOpenLink(link.url)
                if (call.kind == CallKind.LOOK && canAnswer && !draft.sending) onGo()
            }
        }
        CallPagesTile(core = core, call = call, hostFiles = hostFiles, onOpenArtifact = onOpenArtifact)
        WhyItCameUp(core, call, crew, onOpenLink, onOpenAgent, hostFiles)
        if (call.kind != CallKind.LOOK) {
            Column(verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2)) {
                call.options.forEach { option ->
                    CallOptionTile(
                        core = core,
                        option = option,
                        chosen = option.id in chosen,
                        picked = option.id == call.pick,
                        multi = call.multi == true,
                        enabled = !draft.sending,
                        crew = crew,
                        onOpenLink = onOpenLink,
                        onOpenAgent = onOpenAgent,
                        hostFiles = hostFiles,
                        onChoose = {
                            Haptics.select()
                            onDraft { it.choose(option.id, call) }
                        },
                    )
                }
            }
        }
        call.against?.takeIf { it.isNotBlank() }?.let {
            CallMarkdownText(
                raw = "**${CallWords.AGAINST_IT}** $it",
                strong = palette.secondary,
                style = SikemuxTheme.typography.ui(14f),
                color = palette.tertiary,
                crew = crew,
                onOpenUrl = onOpenLink,
                onOpenAgent = onOpenAgent,
            )
        }
        call.action?.takeIf { it.isNotBlank() }?.let { action ->
            WhatRuns(action, draft.runsOpen) { onDraft { it.copy(runsOpen = !it.runsOpen) } }
        }
        if (call.secret == true) {
            Text(text = CallWords.kept(call.asker.name), style = SikemuxTheme.typography.meta, color = palette.tertiary)
        }
        GoRow(call, draft, ready = draft.ready(call, canAnswer, seen), seen, hasNext, onGo, onNext)
    }
}

@Composable
private fun CallWho(
    call: PersonCall,
    crew: AskCrew,
    nowMs: Long,
    onOpenChat: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val meta = SikemuxTheme.typography.meta
    val hasAgent = CallWords.hasAskerAgent(call)
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth(),
    ) {
        if (hasAgent) {
            val askerFace = crew.named.firstOrNull { it.id == call.asker.agentId }?.face
            AgentInlinePill(
                agentName = call.asker.name,
                mark = { AskerMark(call.asker, size = 14.dp, face = askerFace) },
            )
        } else {
            TeammateInlinePill(name = CallWords.askerLabel(call))
        }
        Text(text = "·", style = meta, color = palette.tertiary)
        Text(text = formatAgeShort(call.raisedAt, nowMs), style = meta, color = palette.warn)
        call.about?.let { about ->
            val aboutFace = crew.named.firstOrNull { it.id == about.agentId }?.face
            Text(text = CallWords.ABOUT, style = meta, color = palette.tertiary)
            AgentInlinePill(
                agentName = about.name,
                mark = { AskerMark(about, size = 14.dp, face = aboutFace) },
            )
        }
        Spacer(modifier = Modifier.weight(1f))
        if (hasAgent) {
            SikemuxChip(title = CallWords.OPEN_CHAT, onClick = onOpenChat)
        }
    }
}

@Composable
private fun QuestionLines(
    call: PersonCall,
    crew: AskCrew,
    onOpenLink: (String) -> Unit,
    onOpenAgent: (String) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val (first, rest) = CallWords.questionLines(call)
    SelectionContainer {
        Column(verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h)) {
            CallMarkdownText(
                raw = first,
                strong = palette.ink,
                style = typography.ui(21f, FontWeight.SemiBold),
                color = palette.ink,
                crew = crew,
                onOpenUrl = onOpenLink,
                onOpenAgent = onOpenAgent,
            )
            rest.forEach { line ->
                CallMarkdownText(
                    raw = line,
                    strong = palette.ink,
                    style = typography.body,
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
private fun WhyItCameUp(
    core: String,
    call: PersonCall,
    crew: AskCrew,
    onOpenLink: (String) -> Unit,
    onOpenAgent: (String) -> Unit,
    hostFiles: HostFiles?,
) {
    val palette = SikemuxTheme.palette
    val style = SikemuxTheme.typography.ui(14f)
    val brief = call.brief
    val lines =
        buildList {
            call.context?.takeIf { it.isNotBlank() }?.let(::add)
            if (call.context.isNullOrBlank() && brief != null) {
                listOf(brief.tried, brief.shows, brief.cannotUndo).filter { it.isNotBlank() }.forEach(::add)
            }
            call.evidence.orEmpty().filter { it.picture == null }.forEach { add(it.what) }
        }
    val pictures = call.evidence.orEmpty().filter { !it.picture.isNullOrBlank() }
    if (lines.isEmpty() && pictures.isEmpty()) return
    Column(verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2)) {
        SectionLabel(text = CallWords.WHY_IT_CAME_UP)
        if (lines.isNotEmpty()) {
            SelectionContainer {
                Column(verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h)) {
                    lines.forEach {
                        CallMarkdownText(
                            raw = it,
                            strong = palette.secondary,
                            style = style,
                            color = palette.tertiary,
                            crew = crew,
                            onOpenUrl = onOpenLink,
                            onOpenAgent = onOpenAgent,
                        )
                    }
                }
            }
        }
        pictures.forEach { item ->
            val path = item.picture ?: return@forEach
            Column(verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s1)) {
                CallHostPicture(core = core, path = path, description = item.what, hostFiles = hostFiles)
                if (item.what.isNotBlank()) {
                    Text(text = item.what, style = SikemuxTheme.typography.meta, color = palette.tertiary)
                }
            }
        }
    }
}

@Composable
private fun WhatRuns(
    action: String,
    open: Boolean,
    onToggle: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val reduced = SikemuxTheme.reducedMotion
    val rotation by animateFloatAsState(
        targetValue = if (open) 90f else 0f,
        animationSpec = SikemuxMotion.snappy(reduced),
        label = "whatRunsChevron",
    )
    Column(verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h)) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1),
            verticalAlignment = Alignment.CenterVertically,
            modifier =
                Modifier
                    .clickable(role = Role.Button) {
                        Haptics.treeFold(opening = !open)
                        onToggle()
                    }.padding(vertical = SikemuxSpace.s1),
        ) {
            Icon(
                imageVector = PhoneIcons.Chevron,
                contentDescription = null,
                tint = palette.tertiary,
                modifier = Modifier.size(14.dp).rotate(rotation),
            )
            Text(text = CallWords.WHAT_RUNS, style = typography.ui(14f, FontWeight.Medium), color = palette.secondary)
        }
        AnimatedVisibility(
            visible = open,
            enter = fadeIn(SikemuxMotion.snappy(reduced)) + expandVertically(SikemuxMotion.snappy(reduced)),
            exit = fadeOut(SikemuxMotion.snappy(reduced)) + shrinkVertically(SikemuxMotion.snappy(reduced)),
        ) {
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
    }
}

@Composable
private fun GoRow(
    call: PersonCall,
    draft: CallDraft,
    ready: Boolean,
    seen: Boolean,
    hasNext: Boolean,
    onGo: () -> Unit,
    onNext: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val hasGo = call.kind == CallKind.LOOK || call.kind == CallKind.DO || call.options.isNotEmpty()
    if (!hasGo && !hasNext) return
    val label =
        draft.chosen(call).firstOrNull()?.let { id -> call.options.firstOrNull { it.id == id }?.label }
    val words =
        when {
            call.kind == CallKind.LOOK -> CallWords.SEEN
            call.kind == CallKind.DO -> label ?: CallWords.DONE
            seen -> CallWords.GO_WITH_THIS
            else -> CallWords.CONNECTING
        }
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2, Alignment.End),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth(),
    ) {
        if (hasNext) {
            Text(
                text = CallWords.NEXT_ASK,
                style = typography.ui(14.5f, FontWeight.Medium),
                color = palette.secondary,
                modifier =
                    Modifier
                        .heightIn(min = 40.dp)
                        .clickable(role = Role.Button, onClick = onNext)
                        .padding(horizontal = SikemuxSpace.s3h, vertical = SikemuxSpace.s2h),
            )
        }
        if (hasGo) {
            Text(
                text = words,
                style = typography.ui(15f, FontWeight.SemiBold),
                color = palette.ground,
                maxLines = 1,
                modifier =
                    Modifier
                        .alpha(if (ready) 1f else DISABLED_ALPHA)
                        .clip(RoundedCornerShape(SikemuxRadius.control))
                        .background(palette.accent)
                        .clickable(enabled = ready, role = Role.Button, onClick = onGo)
                        .heightIn(min = 40.dp)
                        .padding(horizontal = SikemuxSpace.s4, vertical = SikemuxSpace.s2h),
            )
        }
    }
}

private const val DISABLED_ALPHA = 0.5f
