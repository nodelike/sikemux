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
import com.nodelike.sikemux.core.ChatRole
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PauseBackdropEffect
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import kotlinx.coroutines.launch

private enum class TranscriptItemType { Header, User, Assistant, Letters, Footer }

private fun transcriptItemType(entry: ShownRowEntry): TranscriptItemType =
    when {
        !entry.message.letters.isNullOrEmpty() -> TranscriptItemType.Letters
        entry.message.role == ChatRole.USER -> TranscriptItemType.User
        else -> TranscriptItemType.Assistant
    }

@Composable
fun TranscriptList(
    entries: List<ShownRowEntry>,
    drawn: Int,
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

    val isNearTop by remember {
        derivedStateOf {
            listState.firstVisibleItemIndex <= 2
        }
    }

    PauseBackdropEffect(active = listState.isScrollInProgress || running)

    LaunchedEffect(listState.isScrollInProgress, isNearBottom) {
        if (listState.isScrollInProgress) {
            autoFollow = isNearBottom
        } else if (isNearBottom) {
            autoFollow = true
        }
    }

    LaunchedEffect(isNearTop, hasEarlier, earlier) {
        if (isNearTop && hasEarlier && earlier == EarlierState.Idle) {
            onLoadEarlier()
        }
    }

    LaunchedEffect(drawn, entries.size) {
        if (autoFollow && entries.isNotEmpty() && !listState.isScrollInProgress) {
            val target = entries.size + 1
            listState.scrollToItem(target)
        }
    }

    LaunchedEffect(scrollToLatestTick) {
        if (scrollToLatestTick > 0 && entries.isNotEmpty()) {
            autoFollow = true
            listState.animateScrollToItem(entries.size + 1)
        }
    }

    LaunchedEffect(revealRowId, entries) {
        val targetId = revealRowId ?: return@LaunchedEffect
        val index = entries.indexOfFirst { it.message.id == targetId }
        if (index >= 0) {
            autoFollow = false
            listState.animateScrollToItem(index + 1)
            onRevealed()
        }
    }

    Box(modifier = modifier.fillMaxSize()) {
        LazyColumn(
            state = listState,
            contentPadding = PaddingValues(horizontal = 16.dp, vertical = 8.dp),
            modifier = Modifier.fillMaxSize(),
        ) {
            item(key = "__header__", contentType = TranscriptItemType.Header) {
                EarlierHeader(
                    hasEarlier = hasEarlier,
                    earlier = earlier,
                    lost = earlierLost,
                    onRetry = onLoadEarlier,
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
                scope.launch {
                    val target = (entries.size + 1).coerceAtLeast(0)
                    listState.animateScrollToItem(target)
                }
            },
            modifier = Modifier.align(Alignment.BottomCenter).padding(bottom = 10.dp),
        )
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
            hasEarlier ->
                Row(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (earlier == EarlierState.Loading) {
                        CircularProgressIndicator(
                            color = palette.inkDim,
                            strokeWidth = 1.5.dp,
                            modifier = Modifier.size(13.dp),
                        )
                    }
                    Text(text = "Loading earlier messages…", style = typography.ui(12.5f), color = palette.tertiary)
                }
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
