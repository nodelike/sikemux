package com.nodelike.sikemux.chat.transcript

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.AgentLetter
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.ChatRole
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PauseBackdropEffect
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.fadeEdges
import com.nodelike.sikemux.haptics.Haptics
import kotlinx.coroutines.launch

private enum class TranscriptItemType { Header, User, Assistant, Letters, Footer }

private fun transcriptItemType(entry: ShownRowEntry): TranscriptItemType =
    when {
        !entry.message.letters.isNullOrEmpty() -> TranscriptItemType.Letters
        entry.message.role == ChatRole.USER -> TranscriptItemType.User
        else -> TranscriptItemType.Assistant
    }

private data class TranscriptTailKey(
    val id: String,
    val parts: List<ChatPart>,
    val letters: List<AgentLetter>?,
    val unsent: UnsentStatus?,
    val running: Boolean,
)

internal fun shouldAutoLoadEarlier(
    autoFollow: Boolean,
    userScrolledAway: Boolean,
    isNearTop: Boolean,
    canScroll: Boolean,
    hasEarlier: Boolean,
): Boolean = !autoFollow && userScrolledAway && isNearTop && canScroll && hasEarlier

internal fun transcriptTailFollowKey(
    entries: List<ShownRowEntry>,
    running: Boolean,
): Any? {
    val last = entries.lastOrNull() ?: return null
    return TranscriptTailKey(
        id = last.message.id,
        parts = last.message.parts,
        letters = last.message.letters,
        unsent = last.look.unsent,
        running = running,
    )
}

@Composable
fun TranscriptList(
    entries: List<ShownRowEntry>,
    running: Boolean,
    hasEarlier: Boolean,
    earlier: EarlierState,
    earlierLost: Boolean,
    revealRowId: String?,
    onRevealed: () -> Unit,
    onLoadEarlier: () -> Unit,
    ctx: TranscriptRowContext,
    callbacks: MessageRowCallbacks,
    footer: @Composable () -> Unit,
    modifier: Modifier = Modifier,
    scrollToLatestTick: Int = 0,
    listState: LazyListState = rememberLazyListState(),
) {
    val scope = rememberCoroutineScope()
    var autoFollow by remember { mutableStateOf(true) }
    var userScrolledAway by remember { mutableStateOf(false) }
    var programmaticScroll by remember { mutableStateOf(false) }

    val isNearBottom by remember {
        derivedStateOf {
            val layout = listState.layoutInfo
            val total = layout.totalItemsCount
            if (total == 0) {
                true
            } else {
                val lastVisible = layout.visibleItemsInfo.lastOrNull()?.index ?: 0
                lastVisible >= total - 2
            }
        }
    }

    PauseBackdropEffect(active = listState.isScrollInProgress || running)

    TranscriptScrollEffects(
        listState = listState,
        entries = entries,
        running = running,
        hasEarlier = hasEarlier,
        earlier = earlier,
        revealRowId = revealRowId,
        scrollToLatestTick = scrollToLatestTick,
        isNearBottom = isNearBottom,
        autoFollow = autoFollow,
        userScrolledAway = userScrolledAway,
        programmaticScroll = programmaticScroll,
        onAutoFollowChange = { autoFollow = it },
        onUserScrolledAwayChange = { userScrolledAway = it },
        onProgrammaticScrollChange = { programmaticScroll = it },
        onRevealed = onRevealed,
        onLoadEarlier = onLoadEarlier,
    )

    Box(modifier = modifier.fillMaxSize()) {
        LazyColumn(
            state = listState,
            contentPadding = PaddingValues(horizontal = 16.dp, vertical = 8.dp),
            modifier = Modifier.fillMaxSize().fadeEdges(listState),
        ) {
            item(key = "__header__", contentType = TranscriptItemType.Header) {
                EarlierHeader(
                    hasEarlier = hasEarlier,
                    earlier = earlier,
                    lost = earlierLost,
                    onRetry = {
                        autoFollow = false
                        onLoadEarlier()
                    },
                )
            }
            items(
                items = entries,
                key = { it.message.id },
                contentType = ::transcriptItemType,
            ) { entry ->
                MessageRow(entry = entry, ctx = ctx, callbacks = callbacks)
            }
            item(key = "__footer__", contentType = TranscriptItemType.Footer) {
                footer()
            }
        }

        JumpToLatestButton(
            visible = !isNearBottom && entries.isNotEmpty(),
            onClick = {
                Haptics.jumpToBottom()
                autoFollow = true
                userScrolledAway = false
                scope.launch {
                    val target = (entries.size + 1).coerceAtLeast(0)
                    programmaticScroll = true
                    try {
                        listState.animateScrollToItem(target)
                    } finally {
                        programmaticScroll = false
                    }
                }
            },
            modifier = Modifier.align(Alignment.BottomCenter).padding(bottom = 10.dp),
        )
    }
}

@Composable
private fun TranscriptScrollEffects(
    listState: LazyListState,
    entries: List<ShownRowEntry>,
    running: Boolean,
    hasEarlier: Boolean,
    earlier: EarlierState,
    revealRowId: String?,
    scrollToLatestTick: Int,
    isNearBottom: Boolean,
    autoFollow: Boolean,
    userScrolledAway: Boolean,
    programmaticScroll: Boolean,
    onAutoFollowChange: (Boolean) -> Unit,
    onUserScrolledAwayChange: (Boolean) -> Unit,
    onProgrammaticScrollChange: (Boolean) -> Unit,
    onRevealed: () -> Unit,
    onLoadEarlier: () -> Unit,
) {
    val canScroll by remember {
        derivedStateOf { listState.canScrollForward || listState.canScrollBackward }
    }
    val isNearTop by remember {
        derivedStateOf { listState.firstVisibleItemIndex <= 2 }
    }

    LaunchedEffect(listState.isScrollInProgress, isNearBottom, programmaticScroll) {
        if (listState.isScrollInProgress && !programmaticScroll) {
            onAutoFollowChange(isNearBottom)
            if (!isNearBottom) onUserScrolledAwayChange(true)
        } else if (!listState.isScrollInProgress && isNearBottom) {
            onAutoFollowChange(true)
            onUserScrolledAwayChange(false)
        }
    }

    val autoLoadReady =
        shouldAutoLoadEarlier(
            autoFollow = autoFollow,
            userScrolledAway = userScrolledAway,
            isNearTop = isNearTop,
            canScroll = canScroll,
            hasEarlier = hasEarlier,
        )
    LaunchedEffect(autoLoadReady) {
        if (autoLoadReady && earlier == EarlierState.Idle) {
            onLoadEarlier()
        }
    }

    val tailFollowKey = transcriptTailFollowKey(entries, running)
    LaunchedEffect(tailFollowKey) {
        if (autoFollow && entries.isNotEmpty() && !listState.isScrollInProgress) {
            onProgrammaticScrollChange(true)
            try {
                listState.scrollToItem(entries.size + 1)
            } finally {
                onProgrammaticScrollChange(false)
            }
        }
    }

    LaunchedEffect(scrollToLatestTick) {
        if (scrollToLatestTick > 0 && entries.isNotEmpty()) {
            onAutoFollowChange(true)
            onUserScrolledAwayChange(false)
            onProgrammaticScrollChange(true)
            try {
                listState.animateScrollToItem(entries.size + 1)
            } finally {
                onProgrammaticScrollChange(false)
            }
        }
    }

    LaunchedEffect(revealRowId, entries) {
        val targetId = revealRowId ?: return@LaunchedEffect
        val index = entries.indexOfFirst { it.message.id == targetId }
        if (index >= 0) {
            onAutoFollowChange(false)
            onProgrammaticScrollChange(true)
            try {
                listState.animateScrollToItem(index + 1)
            } finally {
                onProgrammaticScrollChange(false)
            }
            onRevealed()
        }
    }
}

@Composable
private fun EarlierHeader(
    hasEarlier: Boolean,
    earlier: EarlierState,
    lost: Boolean,
    onRetry: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier.fillMaxWidth().padding(top = 8.dp, bottom = 6.dp),
    ) {
        when {
            hasEarlier && earlier == EarlierState.Failed ->
                Row(
                    horizontalArrangement = Arrangement.spacedBy(5.dp),
                    modifier = Modifier.clickable(onClick = onRetry),
                ) {
                    Text(
                        text = "Couldn't load earlier messages ·",
                        style = typography.ui(12.5f),
                        color = palette.tertiary,
                    )
                    Text(text = "Retry", style = typography.ui(12.5f, FontWeight.Medium), color = palette.ink)
                }
            hasEarlier && earlier == EarlierState.Loading ->
                Row(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    CircularProgressIndicator(
                        color = palette.inkDim,
                        strokeWidth = 1.5.dp,
                        modifier = Modifier.size(13.dp),
                    )
                    Text(text = "Loading earlier messages…", style = typography.ui(12.5f), color = palette.tertiary)
                }
            hasEarlier ->
                Text(
                    text = "Load earlier messages",
                    style = typography.ui(12.5f, FontWeight.Medium),
                    color = palette.tertiary,
                    modifier = Modifier.clickable(onClick = onRetry).padding(horizontal = 8.dp, vertical = 2.dp),
                )
            lost ->
                Text(text = ChatWords.EARLIER_LOST, style = typography.ui(12.5f), color = palette.tertiary)
        }
    }
}

@Composable
fun JumpToLatestButton(
    visible: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val reduced = SikemuxTheme.reducedMotion
    AnimatedVisibility(
        visible = visible,
        enter = fadeIn(SikemuxMotion.fluid(reduced)) + scaleIn(SikemuxMotion.fluid(reduced), initialScale = 0.85f),
        exit = fadeOut(SikemuxMotion.fluid(reduced)) + scaleOut(SikemuxMotion.fluid(reduced), targetScale = 0.85f),
        modifier = modifier,
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier =
                Modifier
                    .size(36.dp)
                    .shadow(8.dp, CircleShape)
                    .clip(CircleShape)
                    .background(palette.composer)
                    .border(1.dp, palette.border, CircleShape)
                    .clickable(onClick = onClick),
        ) {
            BrandMark(
                vector = PhoneIcons.ArrowDown,
                size = 16.dp,
                tint = palette.inkDim,
                contentDescription = "Jump to latest message",
            )
        }
    }
}
