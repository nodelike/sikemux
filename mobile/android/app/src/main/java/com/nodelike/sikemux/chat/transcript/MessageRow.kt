package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.ChatDetail
import com.nodelike.sikemux.core.ChatMessage
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.ChatRole
import com.nodelike.sikemux.core.PartTree
import com.nodelike.sikemux.core.WhyChip
import com.nodelike.sikemux.core.normalized
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics

@Composable
fun MessageRow(
    entry: ShownRowEntry,
    ctx: TranscriptRowContext,
    callbacks: MessageRowCallbacks,
    modifier: Modifier = Modifier,
) {
    val look = entry.look
    Column(modifier = modifier.fillMaxWidth()) {
        if (look.team != null && look.teamId != null) {
            TeamFoldLineRow(
                line = look.team,
                open = look.teamOpen,
                all = look.teamAll,
                onToggle = { callbacks.onToggleTeam(look.teamId) },
                onShowAll = { callbacks.onShowTeamAll(look.teamId) },
                onOpenAgent = callbacks.onOpenAgent,
                crew = ctx.crew,
                detail = ctx.detail,
            )
        }
        WorkFoldBlock(look = look, ctx = ctx, callbacks = callbacks)
        if (!look.hidden) {
            val message = entry.message
            when {
                !message.letters.isNullOrEmpty() ->
                    LettersMessageRow(
                        message = message,
                        letters = message.letters,
                        strip = look.strip,
                        followsTeamLetter = look.followsTeamLetter,
                        ctx = ctx,
                        callbacks = callbacks,
                        hasResumed = look.hasResumed,
                    )
                message.role == ChatRole.USER ->
                    UserMessageRow(message = message, look = look, ctx = ctx, callbacks = callbacks)
                else ->
                    AssistantMessageRow(message = message, look = look, ctx = ctx, callbacks = callbacks)
            }
        }
    }
}

@Composable
private fun AssistantMessageRow(
    message: ChatMessage,
    look: RowLook,
    ctx: TranscriptRowContext,
    callbacks: MessageRowCallbacks,
) {
    val shownParts =
        remember(message.parts, look.kept) {
            val kept = look.kept
            if (kept == null) message.parts else message.parts.filterIndexed { idx, _ -> idx in kept }
        }
    val apart =
        remember(message.parts, message.fold, message.team) {
            val fold = message.fold
            if (message.team != null || fold == null) {
                emptySet()
            } else {
                val shownIdx = fold.shown.map { it.toInt() }.toHashSet()
                message.parts.mapIndexedNotNull { idx, p -> if (idx in shownIdx) p.partId else null }.toHashSet()
            }
        }
    val tucked = remember(message.parts, message.fold, look.underLine) { tuckedParts(message, look.underLine) }
    val whyChips = remember(message.chips, ctx.agentId) { WhyLink.forChat(message.chips.orEmpty(), ctx.agentId) }
    val rowCrew = remember(ctx.crew, message.named) { ctx.crew.naming(message.named.orEmpty()) }
    val restoredMap = ctx.leftOutRestored[message.id]

    Column(
        modifier =
            Modifier
                .fillMaxWidth()
                .clickable {
                    Haptics.tabSwitch()
                    callbacks.onTapMessage(message)
                },
    ) {
        MessagePartsColumn(
            parts = shownParts,
            apart = apart,
            tucked = tucked,
            verbChars = look.verbChars,
            live = look.live,
            restored = restoredMap,
            rowCrew = rowCrew,
            whyChips = whyChips,
            ctx = ctx,
            callbacks = callbacks,
        )
        if (!look.live) {
            LeftOutRow(
                message = message,
                shown = restoredMap != null,
                hasRestoredTree = !restoredMap.isNullOrEmpty(),
                onToggle = { callbacks.onToggleLeftOut(message.id) },
            )
        }
        if (look.strip != null) {
            MessageActionStrip(strip = look.strip, mine = false)
        }
    }
}

// The parts of a row that hang off its work's line where the line is open: what it would fold, and the calls that
// failed among them.
private fun tuckedParts(
    message: ChatMessage,
    underLine: Boolean,
): Set<String> {
    if (!underLine) return emptySet()
    val shown = message.fold?.shown?.mapTo(HashSet()) { it.toInt() }
    return message.parts
        .filterIndexed { index, part ->
            val folds = if (shown == null) ChatDetailFolding.partTuckedWhileLive(part) else index !in shown
            folds || (part is ChatPart.Tool && ChatDetailFolding.isToolFailure(part))
        }
        .mapTo(HashSet()) { it.partId }
}

// Keeps what the agent says clear of the work above and below it, which is often a message of its own.
private val PROSE_GAP = 6.dp
private val PROSE_TOP_AFTER_PART = 10.dp

@Composable
private fun MessagePartsColumn(
    parts: List<ChatPart>,
    apart: Set<String>,
    tucked: Set<String>,
    verbChars: Int,
    live: Boolean,
    restored: Map<String, PartTree>?,
    rowCrew: TranscriptCrew,
    whyChips: List<WhyChip>,
    ctx: TranscriptRowContext,
    callbacks: MessageRowCallbacks,
) {
    val groups =
        remember(parts, apart, tucked, restored) {
            PartGroup.of(parts.filter { partHasVisibleContent(it, restored) }, apart, tucked)
        }
    val mdCallbacks =
        remember(callbacks, ctx.core, ctx.fileCache) { callbacks.markdownCallbacks(ctx) }
    val scope =
        remember(ctx, callbacks, mdCallbacks, rowCrew, whyChips, verbChars) {
            TraceScope(ctx, callbacks, mdCallbacks, rowCrew, whyChips, verbWidth(verbChars))
        }

    Column(modifier = Modifier.fillMaxWidth()) {
        groups.forEachIndexed { index, group ->
            val isLast = live && index == groups.lastIndex
            when (group) {
                is PartGroup.Trace ->
                    TraceGroup(group = group, live = isLast, scope = scope) { part ->
                        SinglePartView(part = part, last = false, restored = restored, scope = scope)
                    }
                is PartGroup.Pages -> PageCardView(group.pages, callbacks.onOpenArtifact, ctx.core, ctx.fileCache)
                is PartGroup.Deliverables -> DeliverableCardView(group.id, group.set, ctx, callbacks)
                is PartGroup.Single -> {
                    val prose = group.part is ChatPart.Text && group.part.text.isNotBlank()
                    val topPad = if (index > 0) PROSE_TOP_AFTER_PART else PROSE_GAP
                    SinglePartView(
                        part = group.part,
                        last = isLast,
                        restored = restored,
                        scope = scope,
                        modifier = if (prose) Modifier.padding(top = topPad, bottom = PROSE_GAP) else Modifier,
                    )
                }
            }
        }
    }
}

@Composable
private fun SinglePartView(
    part: ChatPart,
    last: Boolean,
    restored: Map<String, PartTree>?,
    scope: TraceScope,
    modifier: Modifier = Modifier,
) {
    val ctx = scope.ctx
    val palette = SikemuxTheme.palette
    Box(modifier = modifier.fillMaxWidth()) {
        when (part) {
            is ChatPart.Text ->
                ProsePartView(
                    partId = part.id,
                    text = part.text,
                    tree = restored?.get(part.id) ?: part.md,
                    last = last,
                    style = ProseStyle.reply(palette),
                    rowCrew = scope.crew,
                    whyChips = scope.whyChips,
                    ctx = ctx,
                    mdCallbacks = scope.mdCallbacks,
                )
            is ChatPart.Notice -> NoticeOrSubagentPart(part, scope)
            is ChatPart.Tasks -> EndedTasksRow(tasks = part.tasks)
            is ChatPart.Content -> ContentBlockView(part.content, ctx.core, ctx.fileCache, scope.callbacks.onOpenImage)
            is ChatPart.AgentNotice -> AgentNoticeRow(part.notice, ctx)
            is ChatPart.Account -> AccountMoveRow(part.move)
            is ChatPart.ContextHandoff -> ContextHandoffRow(part.handoff)
            is ChatPart.Tool ->
                part.gif?.let { GifPartView(it) } ?: SentToolPartView(part, scope.crew, ctx, scope.mdCallbacks)
            is ChatPart.Thought, is ChatPart.Subagent, is ChatPart.Rotation, is ChatPart.Unknown -> Unit
        }
    }
}

private fun partHasVisibleContent(
    part: ChatPart,
    restored: Map<String, PartTree>?,
): Boolean {
    if (part is ChatPart.Thought) return part.text.isNotBlank()
    if (part !is ChatPart.Text) return true
    val tree = restored?.get(part.id) ?: part.md
    return tree?.blocks?.isNotEmpty() ?: part.text.isNotBlank()
}

@Composable
private fun ProsePartView(
    partId: String,
    text: String,
    tree: PartTree?,
    last: Boolean,
    style: ProseStyle,
    rowCrew: TranscriptCrew,
    whyChips: List<WhyChip>,
    ctx: TranscriptRowContext,
    mdCallbacks: MarkdownCallbacks,
    modifier: Modifier = Modifier,
) {
    LaunchedEffect(partId, last) {
        if (last) ctx.markWatched(partId, true)
    }
    LongMarkdownText(
        id = partId,
        text = text,
        tree = tree,
        live = last,
        style = style,
        crew = rowCrew,
        whyChips = whyChips,
        marks = ctx.finding?.marks(partId),
        watched = partId in ctx.watchedParts,
        isWholeOpen = ctx.isFoldOpen(FoldKeys.whole(partId), false),
        onShowWhole = { ctx.setFold(FoldKeys.whole(partId), true) },
        callbacks = mdCallbacks,
        modifier = modifier,
    )
}

@Composable
private fun NoticeOrSubagentPart(
    part: ChatPart.Notice,
    scope: TraceScope,
) {
    val ctx = scope.ctx
    val card = part.notice.subagent?.let { ctx.subagentLookup(it) }
    if (card != null) {
        TraceSubagentRow(card = card, scope = scope)
    } else {
        val key = FoldKeys.notice(part.id)
        val open = ctx.isFoldOpen(key, ctx.detail.normalized() == ChatDetail.FULL)
        TaskNoticeRow(notice = part.notice, open = open, onToggle = { ctx.setFold(key, !open) })
    }
}

@Composable
private fun SentToolPartView(
    part: ChatPart.Tool,
    rowCrew: TranscriptCrew,
    ctx: TranscriptRowContext,
    mdCallbacks: MarkdownCallbacks,
) {
    val sent = part.sent ?: return
    val key = FoldKeys.sent(part.id)
    val open = ctx.isFoldOpen(key, ctx.detail.normalized() == ChatDetail.FULL)
    SentInterAgentLine(
        row = part.tool.row,
        sent = sent,
        provider = ctx.provider,
        crew = rowCrew,
        open = open,
        onToggle = { ctx.setFold(key, !open) },
        mdCallbacks = mdCallbacks,
    )
}
