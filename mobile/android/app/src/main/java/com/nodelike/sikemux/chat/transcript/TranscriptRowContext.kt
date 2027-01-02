package com.nodelike.sikemux.chat.transcript

import androidx.compose.runtime.Immutable
import androidx.compose.ui.graphics.ImageBitmap
import com.nodelike.sikemux.core.AgentFace
import com.nodelike.sikemux.core.ChatDetail
import com.nodelike.sikemux.core.ChatMessage
import com.nodelike.sikemux.core.ClosedCard
import com.nodelike.sikemux.core.DecidedLine
import com.nodelike.sikemux.core.DeliverableInfoParams
import com.nodelike.sikemux.core.DeliverableSet
import com.nodelike.sikemux.core.DeliverableShareResult
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.OverruledDecision
import com.nodelike.sikemux.core.PartTree
import com.nodelike.sikemux.core.ShareDeliverableParams
import com.nodelike.sikemux.core.StopDeliverableShareParams
import com.nodelike.sikemux.core.SubagentCard
import com.nodelike.sikemux.core.ToolDetail

@Immutable
data class MessageRowCallbacks(
    val onTapMessage: (ChatMessage) -> Unit = {},
    val onRetryUnsent: (String) -> Unit = {},
    val onStartEdit: (ChatMessage) -> Unit = {},
    val onCancelEdit: () -> Unit = {},
    val onSendEdit: (String, String) -> Unit = { _, _ -> },
    val onToggleWork: (String) -> Unit = {},
    val onToggleLive: () -> Unit = {},
    val onToggleTeam: (String) -> Unit = {},
    val onShowTeamAll: (String) -> Unit = {},
    val onToggleLeftOut: (String) -> Unit = {},
    val onOpenUrl: (String) -> Unit = {},
    val onOpenAgent: (String) -> Unit = {},
    val onOpenSubagent: ((String) -> Unit)? = null,
    val onOpenArtifact: ((String, String) -> Unit)? = null,
    val onOpenImage: (ImageBitmap, String) -> Unit = { _, _ -> },
    val onOpenHostImage: (String) -> Unit = {},
) {
    fun markdownCallbacks(ctx: TranscriptRowContext): MarkdownCallbacks =
        MarkdownCallbacks(
            onOpenUrl = onOpenUrl,
            onOpenAgent = onOpenAgent,
            onOpenHostImage = onOpenHostImage,
            onOpenArtifact = onOpenArtifact,
            onOpenImage = onOpenImage,
            pictures = ctx.core?.let { core -> ctx.fileCache?.let { files -> MarkdownPictures(core, files) } },
        )
}

@Immutable
data class TranscriptRowContext(
    val core: String?,
    val agentId: String?,
    val provider: String,
    val chief: Boolean,
    val detail: ChatDetail = ChatDetail.QUIET,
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
    val waiting: Boolean = false,
    val canAct: Boolean = false,
    val onOverruleDecision: (suspend (DecidedLine) -> Unit)? = null,
    val onUndoOverrule: (suspend (OverruledDecision) -> Unit)? = null,
    val onReopenCard: (suspend (ClosedCard) -> Unit)? = null,
    val loadDeliverableInfo: (suspend (DeliverableInfoParams) -> DeliverableSet?)? = null,
    val shareDeliverable: (suspend (ShareDeliverableParams) -> DeliverableShareResult)? = null,
    val stopDeliverableShare: (suspend (StopDeliverableShareParams) -> Unit)? = null,
    val onReportNotice: ((String) -> Unit)? = null,
)
