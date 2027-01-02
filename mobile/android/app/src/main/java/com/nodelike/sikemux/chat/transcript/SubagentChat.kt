package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import com.nodelike.sikemux.core.ChatDetail
import com.nodelike.sikemux.core.SubagentCard
import com.nodelike.sikemux.core.SubagentState
import com.nodelike.sikemux.core.normalized
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.DialogBarIcons
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme

// A subagent's own chat, over the one it was started from. Its work is what there is to read, so none of it folds.
@Composable
internal fun SubagentChat(
    sessionId: String,
    rows: ChatRows,
    ctx: TranscriptRowContext,
    callbacks: MessageRowCallbacks,
    onClose: () -> Unit,
) {
    val card = remember(rows, sessionId) { findSubagentCard(rows, sessionId) }
    val running = card?.state == SubagentState.RUNNING
    val detail = if (ctx.detail.normalized() == ChatDetail.FULL) ChatDetail.FULL else ChatDetail.COMPACT
    val own = remember(ctx, detail) { ctx.copy(detail = detail, canAct = false) }
    val entries =
        remember(rows, sessionId, running, ctx.isFoldOpen, detail) {
            ShownRows.buildEntries(
                rows =
                    rows.copy(
                        head = rows.head.copy(running = running),
                        messages = rows.subagentRows[sessionId].orEmpty(),
                    ),
                isOpen = ctx.isFoldOpen,
                detail = detail,
            )
        }
    val palette = SikemuxTheme.palette
    Dialog(
        onDismissRequest = onClose,
        properties = DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false),
    ) {
        DialogBarIcons()
        Column(
            modifier = Modifier.fillMaxSize().background(palette.ground).statusBarsPadding().navigationBarsPadding(),
        ) {
            SubagentHeader(card = card, provider = ctx.provider, onClose = onClose)
            Hairline(color = palette.border.copy(alpha = 0.7f))
            Box(modifier = Modifier.weight(1f).fillMaxWidth()) {
                if (entries.isEmpty()) {
                    Text(
                        text = "No output yet.",
                        style = SikemuxTheme.typography.meta,
                        color = palette.tertiary,
                        modifier = Modifier.align(Alignment.Center),
                    )
                } else {
                    TranscriptList(
                        entries = entries,
                        running = running,
                        hasEarlier = false,
                        earlier = EarlierState.Idle,
                        earlierLost = false,
                        revealRowId = null,
                        onRevealed = {},
                        onLoadEarlier = {},
                        ctx = own,
                        callbacks = remember(callbacks) { callbacks.copy(onTapMessage = {}) },
                        footer = {
                            Column(modifier = Modifier.fillMaxWidth().padding(bottom = 28.dp)) {
                                if (running) {
                                    val doing = card?.lastTool?.row?.activity?.let { DoingLine.of(it) }
                                    ActivityStatusLine(doing = doing, sinceMs = null)
                                }
                            }
                        },
                    )
                }
            }
        }
    }
}

@Composable
private fun SubagentHeader(
    card: SubagentCard?,
    provider: String,
    onClose: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().padding(start = 6.dp, end = 16.dp, top = 4.dp, bottom = 4.dp),
    ) {
        IconActionButton(onClick = onClose, contentDescription = "Back", tint = palette.ink) {
            BrandMark(vector = PhoneIcons.Back, size = 18.dp)
        }
        SubagentMark(provider = provider)
        Text(
            text = card?.name ?: "Subagent",
            style = typography.ui(16f, FontWeight.SemiBold),
            color = palette.ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        if (card != null) {
            Text(
                text = subagentStatusWord(card.state),
                style = typography.mono(10.5f),
                color = subagentStatusInk(card.state),
                maxLines = 1,
            )
        }
    }
}
