package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.AgentFace
import com.nodelike.sikemux.core.ChatMessage
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.ChatRole
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.PartTree
import com.nodelike.sikemux.core.SubagentCard
import com.nodelike.sikemux.core.SubagentState
import com.nodelike.sikemux.core.ToolDetail
import com.nodelike.sikemux.core.WhyChip
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics

@Immutable
data class MessageRowCallbacks(
    val onTapMessage: (ChatMessage) -> Unit = {},
    val onRetryUnsent: (String) -> Unit = {},
    val onStartEdit: (ChatMessage) -> Unit = {},
    val onCancelEdit: () -> Unit = {},
    val onSendEdit: (String, String) -> Unit = { _, _ -> },
    val onToggleWork: (String) -> Unit = {},
    val onToggleTeam: (String) -> Unit = {},
    val onShowTeamAll: (String) -> Unit = {},
    val onToggleLeftOut: (String) -> Unit = {},
    val onOpenUrl: (String) -> Unit = {},
    val onOpenAgent: (String) -> Unit = {},
    val onOpenSubagent: ((String) -> Unit)? = null,
    val onOpenArtifact: ((String, String) -> Unit)? = null,
    val onOpenImage: (ImageBitmap, String) -> Unit = { _, _ -> },
    val onOpenHostImage: (String) -> Unit = {},
)

@Immutable
data class TranscriptRowContext(
    val core: String?,
    val agentId: String?,
    val provider: String,
    val chief: Boolean,
    val face: AgentFace? = null,
    val crew: TranscriptCrew,
    val finding: Finding?,
    val subagentRows: Map<String, List<ChatMessage>>,
    val subagentLookup: (String) -> SubagentCard?,
    val leftOutRestored: Map<String, Map<String, PartTree>>,
    val watchedParts: Set<String>,
    val isFoldOpen: (String, Boolean) -> Boolean,
    val setFold: (String, Boolean) -> Unit,
    val markWatched: (String, Boolean) -> Unit,
    val loadToolDetail: (suspend (String, Boolean) -> ToolDetail)?,
    val fileCache: HostFiles?,
)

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
                crew = ctx.crew,
            )
        }
        if (look.summary != null) {
            WorkSummaryRow(
                tookMs = look.summary.took,
                calls = look.summary.calls,
                thought = look.summary.thought,
                open = look.workOpen,
                provider = ctx.provider,
                chief = ctx.chief,
                onToggle = { callbacks.onToggleWork(look.summary.id) },
                face = ctx.face,
            )
        }
        if (!look.hidden) {
            val message = entry.message
            when {
                !message.letters.isNullOrEmpty() ->
                    LettersMessageRow(
                        message = message,
                        letters = message.letters,
                        strip = look.strip,
                        ctx = ctx,
                        callbacks = callbacks,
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
            id = message.id,
            parts = shownParts,
            apart = apart,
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

@Composable
fun MessagePartsColumn(
    id: String,
    parts: List<ChatPart>,
    apart: Set<String>,
    live: Boolean,
    restored: Map<String, PartTree>?,
    rowCrew: TranscriptCrew,
    whyChips: List<WhyChip>,
    ctx: TranscriptRowContext,
    callbacks: MessageRowCallbacks,
) {
    val groups = remember(parts, apart) { PartGroup.of(parts, apart) }
    val mdCallbacks =
        remember(callbacks) {
            MarkdownCallbacks(
                onOpenUrl = callbacks.onOpenUrl,
                onOpenAgent = callbacks.onOpenAgent,
                onOpenHostImage = callbacks.onOpenHostImage,
            )
        }

    Column(modifier = Modifier.fillMaxWidth()) {
        groups.forEachIndexed { index, group ->
            val isLast = live && index == groups.lastIndex
            when (group) {
                is PartGroup.Tools ->
                    ToolGroupView(
                        id = "$id/${group.id}",
                        parts = group.parts,
                        live = isLast,
                        provider = ctx.provider,
                        crew = rowCrew,
                        isFoldOpen = ctx.isFoldOpen,
                        setFold = ctx.setFold,
                        loadDetail = ctx.loadToolDetail,
                        onOpenAgent = callbacks.onOpenAgent,
                        onOpenImage = callbacks.onOpenImage,
                    )
                is PartGroup.Pages ->
                    PageCardView(pages = group.pages, onOpenArtifact = callbacks.onOpenArtifact)
                is PartGroup.WorkerPages ->
                    WorkerPageLineView(pages = group.pages, onOpenArtifact = callbacks.onOpenArtifact)
                is PartGroup.Single -> {
                    val topPad =
                        if (index > 0 && group.part is ChatPart.Text && group.part.text.isNotBlank()) 10.dp else 0.dp
                    SinglePartView(
                        part = group.part,
                        last = isLast,
                        restored = restored,
                        rowCrew = rowCrew,
                        whyChips = whyChips,
                        ctx = ctx,
                        mdCallbacks = mdCallbacks,
                        callbacks = callbacks,
                        modifier = Modifier.padding(top = topPad),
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
    rowCrew: TranscriptCrew,
    whyChips: List<WhyChip>,
    ctx: TranscriptRowContext,
    mdCallbacks: MarkdownCallbacks,
    callbacks: MessageRowCallbacks,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    Box(modifier = modifier.fillMaxWidth()) {
        when (part) {
            is ChatPart.Text ->
                if (part.text.isNotBlank()) {
                    ProsePartView(
                        partId = part.id,
                        text = part.text,
                        tree = restored?.get(part.id) ?: part.md,
                        last = last,
                        style = ProseStyle.reply(palette),
                        rowCrew = rowCrew,
                        whyChips = whyChips,
                        ctx = ctx,
                        mdCallbacks = mdCallbacks,
                    )
                }
            is ChatPart.Thought -> {
                val words = part.text.trim()
                if (words.isNotEmpty()) {
                    ProsePartView(
                        partId = part.id,
                        text = words,
                        tree = part.md,
                        last = last,
                        style = ProseStyle.thought(palette),
                        rowCrew = rowCrew,
                        whyChips = whyChips,
                        ctx = ctx,
                        mdCallbacks = mdCallbacks,
                        modifier = Modifier.padding(vertical = 6.dp),
                    )
                }
            }
            is ChatPart.Subagent -> SubagentPartItem(part.subagent, rowCrew, ctx, callbacks)
            is ChatPart.Notice -> NoticeOrSubagentPart(part, rowCrew, ctx, callbacks)
            is ChatPart.Tasks -> EndedTasksRow(tasks = part.tasks)
            is ChatPart.Content -> ContentBlockView(part.content, ctx.core, ctx.fileCache, callbacks.onOpenImage)
            is ChatPart.AgentNotice -> AgentNoticeRow(part.notice)
            is ChatPart.Account -> AccountMoveRow(part.move)
            is ChatPart.ContextHandoff -> ContextHandoffRow(part.handoff)
            is ChatPart.Tool -> SentToolPartView(part, rowCrew, ctx, mdCallbacks)
            is ChatPart.Rotation, is ChatPart.Unknown -> Unit
        }
    }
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
    if (last) ctx.markWatched(partId, true)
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
    rowCrew: TranscriptCrew,
    ctx: TranscriptRowContext,
    callbacks: MessageRowCallbacks,
) {
    val card = part.notice.subagent?.let { ctx.subagentLookup(it) }
    if (card != null) {
        SubagentPartItem(card, rowCrew, ctx, callbacks)
    } else {
        val key = FoldKeys.notice(part.id)
        val open = ctx.isFoldOpen(key, false)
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
    val open = ctx.isFoldOpen(key, false)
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

@Composable
private fun SubagentPartItem(
    card: SubagentCard,
    rowCrew: TranscriptCrew,
    ctx: TranscriptRowContext,
    callbacks: MessageRowCallbacks,
) {
    val key = FoldKeys.subagent(card.sessionId)
    val open = ctx.isFoldOpen(key, false)
    SubagentCardRow(
        subagent = card,
        provider = ctx.provider,
        subagentRows = ctx.subagentRows[card.sessionId].orEmpty(),
        open = open,
        onToggle = { ctx.setFold(key, !open) },
        onOpenSubagentChat = callbacks.onOpenSubagent,
        expandedContent = { rows ->
            val flattened = remember(rows) { rows.flatMap { it.parts } }
            MessagePartsColumn(
                id = "subagent/${card.sessionId}",
                parts = flattened,
                apart = emptySet(),
                live = card.state == SubagentState.RUNNING,
                restored = null,
                rowCrew = rowCrew,
                whyChips = emptyList(),
                ctx = ctx,
                callbacks = callbacks,
            )
        },
    )
}
