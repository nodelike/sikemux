package com.nodelike.sikemux.asks

import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalUriHandler
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.design.LocalAnimationsActive
import com.nodelike.sikemux.design.LocalBottomBarClearance
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import com.nodelike.sikemux.home.AwayNoteBanner
import com.nodelike.sikemux.home.AwayNoteState
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

@Composable
fun StoryDeckView(
    hub: Hub,
    store: CallStore,
    asks: List<PendingAsk>,
    snoozed: List<PendingAsk>,
    loaded: Boolean,
    initialCallId: String? = null,
    coreScope: String? = null,
    hostFiles: HostFiles? = null,
    onOpenChat: (core: String, agentId: String) -> Unit,
    onOpenArtifact: (core: String, pageId: String, title: String) -> Unit,
    onOpenCall: (core: String, callId: String) -> Unit,
    onOpenPlaybook: ((core: String) -> Unit)? = null,
    onSecureChange: (Boolean) -> Unit = {},
    modifier: Modifier = Modifier,
) {
    val drafts by store.drafts.collectAsStateWithLifecycle()
    val recent by store.deck.recent.collectAsStateWithLifecycle()
    val failures by store.answerFailures.collectAsStateWithLifecycle()
    val snapshots by hub.snapshots.collectAsStateWithLifecycle()
    val bottomClearance = LocalBottomBarClearance.current
    val nowMs = rememberDeckClock()

    var currentIndex by remember(initialCallId) { mutableIntStateOf(0) }
    var skippedKeys by remember { mutableStateOf<List<String>>(emptyList()) }
    var whyOpen by remember { mutableStateOf(false) }
    var snoozeOpen by remember { mutableStateOf(false) }
    var takeoverOpen by remember { mutableStateOf(false) }

    val orderedAsks =
        remember(asks, skippedKeys) {
            val skipped = skippedKeys.toSet()
            asks.filterNot { it.key in skipped } + asks.filter { it.key in skipped }
        }
    LaunchedEffect(initialCallId, orderedAsks) {
        if (initialCallId != null) {
            val found = orderedAsks.indexOfFirst { it.call.id == initialCallId }
            if (found >= 0) currentIndex = found
        }
    }
    val safeIndex = if (orderedAsks.isEmpty()) 0 else currentIndex.coerceIn(0, orderedAsks.lastIndex)
    val currentAsk = orderedAsks.getOrNull(safeIndex)
    val secret = currentAsk?.call?.secret == true

    DisposableEffect(secret) {
        onSecureChange(secret)
        onDispose { if (secret) onSecureChange(false) }
    }
    DisposableEffect(store) { onDispose { store.deck.flushPending() } }
    LaunchedEffect(currentAsk?.key) {
        currentAsk?.let { store.see(it.core, it.call) }
        whyOpen = false
        snoozeOpen = false
        takeoverOpen = false
    }

    Column(modifier = modifier.fillMaxSize()) {
        AwayNoteBanner(store.note, modifier = Modifier.padding(horizontal = SikemuxSpace.s4))
        if (currentAsk == null) {
            if (!loaded) return@Column
            StoryAllClearView(
                recent = recent,
                snoozed = snoozed,
                nextDeckAtMs = store.deck.nextDeckAtMs(coreScope),
                onUndoDecision = { record -> store.deck.undoPending(record.call.id, record.id) },
                onOpenSnoozed = { ask -> onOpenCall(ask.core, ask.call.id) },
                onUnsnooze = { ask -> store.snooze(ask.core, ask.call, null) },
                modifier = Modifier.weight(1f).padding(bottom = bottomClearance),
            )
            return@Column
        }

        val call = currentAsk.call
        val core = currentAsk.core
        val draft = drafts[call.id] ?: CallDraft()
        val canAnswer = store.canAnswer(core)
        val watchOnly = store.isWatchOnly(core)
        val crew = remember(snapshots, core) { AskCrew.fromView(store.hostView(core)) }
        val playbookCore =
            remember(snapshots, coreScope, core) {
                if (snapshots[core]?.view?.attention != null) {
                    core
                } else {
                    snapshots.entries.firstOrNull { it.value.view?.attention != null }?.key
                }
            }

        StoryDeckProgressBar(
            total = orderedAsks.size,
            currentIndex = safeIndex,
            hasPlaybook = playbookCore != null && onOpenPlaybook != null,
            onOpenPlaybook = { playbookCore?.let { onOpenPlaybook?.invoke(it) } },
            modifier = Modifier.padding(horizontal = SikemuxSpace.s4, vertical = SikemuxSpace.s2),
        )
        failures["$core|${call.id}"]?.let { problem ->
            ReplyFailureBanner(problem = problem, onDismiss = { store.clearFailure(core, call.id) })
        }

        SwipeableDeckCardHost(
            hub = hub,
            store = store,
            ask = currentAsk,
            draft = draft,
            crew = crew,
            nowMs = nowMs,
            canAnswer = canAnswer,
            hasMoreCards = orderedAsks.size > 1,
            hostFiles = hostFiles,
            onSkipCard = {
                val rest = skippedKeys.filterNot { it == currentAsk.key }
                skippedKeys = rest + currentAsk.key
                currentIndex = 0
                store.note.show(AwayNoteState(text = "Moved to end of deck"))
            },
            onOpenWhy = { whyOpen = true },
            onOpenSnooze = { snoozeOpen = true },
            onOpenTakeover = { takeoverOpen = true },
            onOpenChat = onOpenChat,
            onOpenArtifact = onOpenArtifact,
            modifier = Modifier.weight(1f).fillMaxWidth(),
        )

        if (!watchOnly) {
            StoryDeckComposer(
                store = store,
                core = core,
                call = call,
                draft = draft,
                canAnswer = canAnswer,
                hostFiles = hostFiles,
                modifier =
                    Modifier
                        .fillMaxWidth()
                        .padding(
                            start = SikemuxSpace.s3,
                            end = SikemuxSpace.s3,
                            top = SikemuxSpace.s2,
                            bottom = SikemuxSpace.s2 + bottomClearance,
                        ).imePadding(),
            )
        }

        StoryDeckOverlays(
            hub = hub,
            store = store,
            core = core,
            call = call,
            draft = draft,
            crew = crew,
            whyOpen = whyOpen,
            snoozeOpen = snoozeOpen,
            takeoverOpen = takeoverOpen,
            onDismissWhy = { whyOpen = false },
            onDismissSnooze = { snoozeOpen = false },
            onDismissTakeover = { takeoverOpen = false },
            onOpenChat = onOpenChat,
            onOpenArtifact = onOpenArtifact,
        )
    }
}

@Composable
private fun SwipeableDeckCardHost(
    hub: Hub,
    store: CallStore,
    ask: PendingAsk,
    draft: CallDraft,
    crew: AskCrew,
    nowMs: Long,
    canAnswer: Boolean,
    hasMoreCards: Boolean,
    hostFiles: HostFiles?,
    onSkipCard: () -> Unit,
    onOpenWhy: () -> Unit,
    onOpenSnooze: () -> Unit,
    onOpenTakeover: () -> Unit,
    onOpenChat: (core: String, agentId: String) -> Unit,
    onOpenArtifact: (core: String, pageId: String, title: String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val call = ask.call
    val core = ask.core
    val reduced = SikemuxTheme.reducedMotion
    val scope = rememberCoroutineScope()
    val uriHandler = LocalUriHandler.current
    val dragOffsetX = remember(call.id) { Animatable(0f) }
    val swipeAllowedRight = StoryDeckRules.canSwipeApprove(call) && canAnswer && !draft.sending

    Box(
        modifier =
            modifier
                .padding(horizontal = SikemuxSpace.s4)
                .graphicsLayer {
                    translationX = dragOffsetX.value
                    rotationZ = (dragOffsetX.value / 42f).coerceIn(-6f, 6f)
                }.pointerInput(call.id, canAnswer, swipeAllowedRight, hasMoreCards) {
                    detectHorizontalDragGestures(
                        onDragEnd = {
                            settleDeckSwipe(
                                scope = scope,
                                dragOffsetX = dragOffsetX,
                                reduced = reduced,
                                swipeAllowedRight = swipeAllowedRight,
                                hasMoreCards = hasMoreCards,
                                onApprove = { commitDeckPrimary(store, core, call, draft, canAnswer, useUndo = true) },
                                onRejectSwipe = {
                                    Haptics.errorReject()
                                    store.note.show(AwayNoteState(text = StoryDeckRules.SWIPE_NEVER_APPROVES))
                                },
                                onSkip = onSkipCard,
                                onSnooze = onOpenSnooze,
                            )
                        },
                        onDragCancel = {
                            scope.launch { dragOffsetX.animateTo(0f, SikemuxMotion.snappy(reduced)) }
                        },
                        onHorizontalDrag = { _, dragAmount ->
                            scope.launch {
                                val factor = if (dragAmount > 0f && !swipeAllowedRight) 0.25f else 1f
                                dragOffsetX.snapTo((dragOffsetX.value + dragAmount * factor).coerceIn(-360f, 360f))
                            }
                        },
                    )
                },
    ) {
        StoryDeckCardBody(
            hub = hub,
            core = core,
            call = call,
            draft = draft,
            crew = crew,
            nowMs = nowMs,
            canAnswer = canAnswer,
            hostFiles = hostFiles,
            swipeOffset = dragOffsetX.value,
            swipeAllowedRight = swipeAllowedRight,
            onSelectOption = { optionId ->
                Haptics.select()
                store.edit(call.id) { it.chooseExplicit(optionId, call) }
            },
            onCommitPrimary = { commitDeckPrimary(store, core, call, draft, canAnswer) },
            onReleasedHoldEarly = { store.note.show(AwayNoteState(text = StoryDeckRules.KEEP_HOLDING)) },
            onOpenWhy = onOpenWhy,
            onOpenSnooze = onOpenSnooze,
            onOpenChat = { onOpenChat(core, CallWords.desk(call)) },
            onOpenAgent = { agentId -> onOpenChat(core, agentId) },
            onOpenArtifact = { pageId, title -> onOpenArtifact(core, pageId, title) },
            onOpenLink = { url -> runCatching { uriHandler.openUri(url) } },
            onTakeOverTab = onOpenTakeover,
        )
    }
}

@Composable
private fun rememberDeckClock(): Long {
    val active = LocalAnimationsActive.current
    var nowMs by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(active) {
        if (!active) return@LaunchedEffect
        nowMs = System.currentTimeMillis()
        while (true) {
            delay(AGE_TICK_MS)
            nowMs = System.currentTimeMillis()
        }
    }
    return nowMs
}

private const val AGE_TICK_MS = 60_000L
