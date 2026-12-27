package com.nodelike.sikemux.asks

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalUriHandler
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.nodelike.sikemux.core.CallFront
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.design.LocalAnimationsActive
import com.nodelike.sikemux.design.LocalBottomBarClearance
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import com.nodelike.sikemux.home.AwayNoteBanner
import com.nodelike.sikemux.voice.DictationTarget
import com.nodelike.sikemux.voice.dictationIn
import kotlinx.coroutines.delay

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
    onBack: (() -> Unit)? = null,
    onSecureChange: (Boolean) -> Unit = {},
    modifier: Modifier = Modifier,
) {
    val drafts by store.drafts.collectAsStateWithLifecycle()
    val failures by store.answerFailures.collectAsStateWithLifecycle()
    val snapshots by hub.snapshots.collectAsStateWithLifecycle()
    val bottomClearance = LocalBottomBarClearance.current
    val nowMs = rememberDeckClock()

    var currentIndex by remember(initialCallId) { mutableIntStateOf(0) }
    var whyOpen by remember { mutableStateOf(false) }
    var snoozeOpen by remember { mutableStateOf(false) }
    var takeoverOpen by remember { mutableStateOf(false) }
    var frontTab by remember { mutableStateOf<CallFront.Tab?>(null) }
    var writing by remember { mutableStateOf(false) }

    LaunchedEffect(initialCallId, asks) {
        if (initialCallId != null) {
            val found = asks.indexOfFirst { it.call.id == initialCallId }
            if (found >= 0) currentIndex = found
        }
    }
    val safeIndex = if (asks.isEmpty()) 0 else currentIndex.coerceIn(0, asks.lastIndex)
    val currentAsk = asks.getOrNull(safeIndex)

    DisposableEffect(Unit) {
        onSecureChange(false)
        onDispose {}
    }
    DisposableEffect(store) { onDispose { store.deck.flushPending() } }
    LaunchedEffect(currentAsk?.key) {
        currentAsk?.let { store.see(it.core, it.call) }
        whyOpen = false
        snoozeOpen = false
        takeoverOpen = false
        frontTab = null
    }

    Column(modifier = modifier.fillMaxSize()) {
        AwayNoteBanner(store.note, modifier = Modifier.padding(horizontal = SikemuxSpace.s4))
        val topBarMod =
            Modifier.padding(
                start = if (onBack != null) SikemuxSpace.s2 else SikemuxSpace.s4,
                end = SikemuxSpace.s2,
                top = SikemuxSpace.s1,
                bottom = SikemuxSpace.s1,
            )
        if (currentAsk == null) {
            StoryDeckEmpty(
                store = store,
                snapshots = snapshots,
                snoozed = snoozed,
                loaded = loaded,
                coreScope = coreScope,
                onOpenCall = onOpenCall,
                onOpenPlaybook = onOpenPlaybook,
                onBack = onBack,
                topBarModifier = topBarMod,
            )
            return@Column
        }

        val call = currentAsk.call
        val core = currentAsk.core
        val draft = drafts[call.id] ?: CallDraft()
        val canAnswer = store.canAnswer(core)
        val watchOnly = store.isWatchOnly(core)
        val crew = remember(snapshots, core) { AskCrew.fromView(store.hostView(core)) }
        val playbookCore = remember(snapshots, core) { resolvePlaybookCore(snapshots, core) }

        StoryDeckProgressBar(
            total = asks.size,
            currentIndex = safeIndex,
            hasPlaybook = playbookCore != null && onOpenPlaybook != null,
            onOpenPlaybook = { playbookCore?.let { onOpenPlaybook?.invoke(it) } },
            onBack = onBack,
            modifier = topBarMod,
        )
        failures["$core|${call.id}"]?.let { problem ->
            ReplyFailureBanner(problem = problem, onDismiss = { store.clearFailure(core, call.id) })
        }

        DeckCardHost(
            hub = hub,
            store = store,
            ask = currentAsk,
            drafts = drafts,
            crew = crew,
            nowMs = nowMs,
            canAnswer = canAnswer,
            hostFiles = hostFiles,
            onStoryTap = { fraction ->
                storyTapTarget(fraction, safeIndex, asks.size)?.let { target ->
                    Haptics.tabSwitch()
                    currentIndex = target
                }
            },
            onOpenWhy = { whyOpen = true },
            onOpenSnooze = { snoozeOpen = true },
            onOpenTakeover = { takeoverOpen = true },
            onOpenFrontTab = { frontTab = it },
            onOpenChat = onOpenChat,
            onOpenArtifact = onOpenArtifact,
            modifier = Modifier.weight(1f).fillMaxWidth(),
        )

        if (!watchOnly) {
            if (WorkCallRules.isWorkCall(call)) {
                WorkCallBottomDock(store, core, call, draft, canAnswer, bottomClearance)
            } else {
                StoryDeckBottomDock(
                    store = store, core = core, call = call, draft = draft, canAnswer = canAnswer,
                    writing = writing, bottomClearance = bottomClearance,
                    hostFiles = hostFiles, onEngagedChange = { writing = it },
                )
            }
        }

        StoryDeckOverlays(
            hub = hub,
            store = store,
            core = core,
            call = call,
            crew = crew,
            whyOpen = whyOpen,
            snoozeOpen = snoozeOpen,
            takeoverOpen = takeoverOpen,
            frontTab = frontTab,
            onDismissWhy = { whyOpen = false },
            onDismissSnooze = { snoozeOpen = false },
            onDismissTakeover = { takeoverOpen = false },
            onDismissFrontTab = { frontTab = null },
            onOpenChat = onOpenChat,
            onOpenArtifact = onOpenArtifact,
        )
    }
}

@Composable
private fun StoryDeckBottomDock(
    store: CallStore,
    core: String,
    call: com.nodelike.sikemux.core.PersonCall,
    draft: CallDraft,
    canAnswer: Boolean,
    writing: Boolean,
    bottomClearance: androidx.compose.ui.unit.Dp,
    hostFiles: HostFiles?,
    onEngagedChange: (Boolean) -> Unit,
) {
    val hasPrimaryAction = call.options.isNotEmpty()
    val hasComposer = CallWords.hasAskerAgent(call)
    val speaking = dictationIn(DictationTarget.ask(core, call.id, call.asker.agentId.ifBlank { null })) != null
    val primaryLabel =
        remember(call, draft.explicitChosen) { StoryDeckRules.primaryActionLabel(call, draft.explicitChosen) }
    val insets = WindowInsets.navigationBars.union(WindowInsets.ime).only(WindowInsetsSides.Bottom)

    Column(
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier =
            Modifier
                .fillMaxWidth()
                .windowInsetsPadding(insets)
                .padding(
                    start = SikemuxSpace.s2h,
                    end = SikemuxSpace.s2h,
                    top = SikemuxSpace.s1h,
                    bottom = SikemuxSpace.s2 + bottomClearance,
                ),
    ) {
        if (hasPrimaryAction && !(writing && hasComposer)) {
            StoryPrimaryActionButton(
                label = primaryLabel,
                enabled = canAnswer && !draft.sending && !speaking,
                onCommit = { commitDeckPrimary(store, core, call, draft, canAnswer) },
            )
        }
        if (hasComposer) {
            StoryDeckComposer(
                store = store,
                core = core,
                call = call,
                draft = draft,
                canAnswer = canAnswer,
                hostFiles = hostFiles,
                onEngagedChange = onEngagedChange,
                modifier = Modifier.fillMaxWidth(),
            )
        }
    }
}

@Composable
private fun DeckCardHost(
    hub: Hub,
    store: CallStore,
    ask: PendingAsk,
    drafts: Map<String, CallDraft>,
    crew: AskCrew,
    nowMs: Long,
    canAnswer: Boolean,
    hostFiles: HostFiles?,
    onStoryTap: (fraction: Float) -> Unit,
    onOpenWhy: () -> Unit,
    onOpenSnooze: () -> Unit,
    onOpenTakeover: () -> Unit,
    onOpenFrontTab: (CallFront.Tab) -> Unit,
    onOpenChat: (core: String, agentId: String) -> Unit,
    onOpenArtifact: (core: String, pageId: String, title: String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val reduced = SikemuxTheme.reducedMotion
    val uriHandler = LocalUriHandler.current

    AnimatedContent(
        targetState = ask,
        contentKey = { it.key },
        transitionSpec = {
            if (reduced) {
                EnterTransition.None togetherWith ExitTransition.None
            } else {
                fadeIn(tween(STORY_FADE_IN_MS)) togetherWith fadeOut(tween(STORY_FADE_OUT_MS))
            }
        },
        label = "storyDeckCard",
        modifier = modifier,
    ) { shown ->
        val call = shown.call
        val core = shown.core
        StoryDeckCardBody(
            hub = hub,
            core = core,
            call = call,
            draft = drafts[call.id] ?: CallDraft(),
            crew = crew,
            nowMs = nowMs,
            canAnswer = canAnswer,
            hostFiles = hostFiles,
            onStoryTap = onStoryTap,
            onSelectOption = { optionId ->
                Haptics.select()
                store.edit(call.id) { it.chooseExplicit(optionId, call) }
            },
            onOpenWhy = onOpenWhy,
            onOpenSnooze = onOpenSnooze,
            onOpenChat = { onOpenChat(core, CallWords.desk(call)) },
            onOpenAgent = { agentId -> onOpenChat(core, agentId) },
            onOpenArtifact = { pageId, title -> onOpenArtifact(core, pageId, title) },
            onOpenLink = { url -> openAskLink(url, uriHandler) { onOpenArtifact(core, it, "") } },
            onTakeOverTab = onOpenTakeover,
            onOpenFrontTab = onOpenFrontTab,
        )
    }
}

@Composable
private fun ColumnScope.StoryDeckEmpty(
    store: CallStore,
    snapshots: Map<String, com.nodelike.sikemux.core.HostSnapshot>,
    snoozed: List<PendingAsk>,
    loaded: Boolean,
    coreScope: String?,
    onOpenCall: (core: String, callId: String) -> Unit,
    onOpenPlaybook: ((core: String) -> Unit)?,
    onBack: (() -> Unit)?,
    topBarModifier: Modifier,
) {
    val recent by store.deck.recent.collectAsStateWithLifecycle()
    val bottomClearance = LocalBottomBarClearance.current
    val playbookCore = remember(snapshots, coreScope) { resolvePlaybookCore(snapshots, coreScope) }
    StoryDeckEmptyTopBar(
        hasPlaybook = playbookCore != null && onOpenPlaybook != null,
        onOpenPlaybook = { playbookCore?.let { onOpenPlaybook?.invoke(it) } },
        onBack = onBack,
        modifier = topBarModifier,
    )
    if (!loaded) return
    StoryAllClearView(
        recent = recent,
        snoozed = snoozed,
        nextDeckAtMs = store.deck.nextDeckAtMs(coreScope),
        onUndoDecision = { record -> store.deck.undoPending(record.call.id, record.id) },
        onOpenSnoozed = { ask -> onOpenCall(ask.core, ask.call.id) },
        onUnsnooze = { ask -> store.snooze(ask.core, ask.call, null) },
        modifier = Modifier.weight(1f).padding(bottom = bottomClearance),
    )
}

private fun storyTapTarget(
    fraction: Float,
    index: Int,
    count: Int,
): Int? {
    val target =
        when {
            fraction < STORY_TAP_EDGE -> index - 1
            fraction > 1f - STORY_TAP_EDGE -> index + 1
            else -> return null
        }
    return target.takeIf { it in 0 until count }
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

private fun resolvePlaybookCore(
    snapshots: Map<String, com.nodelike.sikemux.core.HostSnapshot>,
    preferred: String?,
): String? =
    preferred?.takeIf { snapshots[it]?.view?.attention != null }
        ?: snapshots.entries.firstOrNull { it.value.view?.attention != null }?.key

private const val AGE_TICK_MS = 60_000L
private const val STORY_TAP_EDGE = 0.3f
private const val STORY_FADE_IN_MS = 180
private const val STORY_FADE_OUT_MS = 120
