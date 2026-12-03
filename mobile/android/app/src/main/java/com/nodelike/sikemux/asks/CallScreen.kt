package com.nodelike.sikemux.asks

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.nodelike.sikemux.core.CallKind
import com.nodelike.sikemux.core.CallState
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import kotlinx.coroutines.delay

@Composable
fun CallScreen(
    store: CallStore,
    core: String,
    callId: String,
    onBack: () -> Unit,
    onOpenCall: (core: String, callId: String) -> Unit,
    onOpenChat: (core: String, agentId: String) -> Unit,
    onSecure: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
    onOpenArtifact: (core: String, pageId: String, title: String) -> Unit = { _, _, _ -> },
    hostFiles: HostFiles? = null,
) {
    val pending by store.asks.collectAsStateWithLifecycle()
    val drafts by store.drafts.collectAsStateWithLifecycle()
    val seenIds by store.seen.collectAsStateWithLifecycle()
    val failures by store.answerFailures.collectAsStateWithLifecycle()
    val replyFailure = failures["$core|$callId"]
    val ask = pending.find(core, callId)
    val latestBack by rememberUpdatedState(onBack)
    LaunchedEffect(ask == null, pending.loaded) {
        val stillOpen = store.hostCall(core, callId)?.state == CallState.OPEN
        if (ask == null && pending.loaded && !stillOpen) latestBack()
    }
    val call = ask?.call ?: store.hostCall(core, callId)?.takeIf { it.state == CallState.OPEN }
    val secret = call?.secret == true
    DisposableEffect(secret) {
        onSecure(secret)
        onDispose { if (secret) onSecure(false) }
    }
    LaunchedEffect(core, callId, call != null) { call?.let { store.see(core, it) } }
    var nowMs by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(Unit) {
        while (true) {
            delay(AGE_TICK_MS)
            nowMs = System.currentTimeMillis()
        }
    }
    val palette = SikemuxTheme.palette
    val density = LocalDensity.current
    val uriHandler = LocalUriHandler.current
    var composerOverlayPx by remember(callId) { mutableIntStateOf(0) }
    val navBottom = WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding()
    Column(
        modifier =
            modifier
                .fillMaxSize()
                .background(palette.ground)
                .statusBarsPadding(),
    ) {
        CallHeader(
            title = call?.let(CallWords::pageTitle).orEmpty(),
            onBack = onBack,
            action = { SnoozeAction(store, core, call, onBack) },
        )
        if (replyFailure != null) {
            ReplyFailureBanner(
                problem = replyFailure,
                onDismiss = { store.clearFailure(core, callId) },
            )
        }
        if (call == null) return@Column
        val draft = drafts[call.id] ?: CallDraft()
        val canAnswer = store.canAnswer(core)
        val watchOnly = store.isWatchOnly(core)
        val seen = call.kind != CallKind.PRODUCTION || call.id in seenIds
        val next = ask?.let(pending::after)
        val crew = remember(pending, core) { AskCrew.fromView(store.hostView(core)) }
        val ready = draft.ready(call, canAnswer, seen)
        val go = { submitCallAnswer(store, core, call, draft, canAnswer, ready) }
        val bottomClearance =
            if (watchOnly) {
                navBottom + SikemuxSpace.s4
            } else {
                with(density) { composerOverlayPx.toDp() } + SikemuxSpace.s4
            }
        Box(modifier = Modifier.weight(1f).fillMaxWidth()) {
            CallBody(
                core = core,
                call = call,
                draft = draft,
                seen = seen,
                canAnswer = canAnswer,
                hasNext = next != null,
                nowMs = nowMs,
                crew = crew,
                hostFiles = hostFiles,
                onDraft = { change -> store.edit(call.id, change) },
                onGo = { if (ready) go() },
                onNext = {
                    Haptics.tabSwitch()
                    next?.let { onOpenCall(it.core, it.call.id) }
                },
                onOpenChat = { onOpenChat(core, CallWords.desk(call)) },
                onOpenAgent = { agentId -> onOpenChat(core, agentId) },
                onOpenArtifact = { pageId, title -> onOpenArtifact(core, pageId, title) },
                onOpenLink = { url -> runCatching { uriHandler.openUri(url) } },
                modifier =
                    Modifier
                        .fillMaxSize()
                        .verticalScroll(rememberScrollState())
                        .padding(
                            start = SikemuxSpace.s4,
                            end = SikemuxSpace.s4,
                            top = SikemuxSpace.s3,
                            bottom = bottomClearance,
                        ),
            )
            if (!watchOnly) {
                Box(
                    modifier =
                        Modifier
                            .align(Alignment.BottomCenter)
                            .fillMaxWidth()
                            .onSizeChanged { composerOverlayPx = it.height }
                            .navigationBarsPadding()
                            .imePadding(),
                ) {
                    CallBottomComposer(
                        store = store,
                        call = call,
                        draft = draft,
                        secret = secret,
                        canAnswer = canAnswer,
                        ready = ready,
                        onSend = go,
                    )
                }
            }
        }
    }
}

private fun submitCallAnswer(
    store: CallStore,
    core: String,
    call: PersonCall,
    draft: CallDraft,
    canAnswer: Boolean,
    ready: Boolean,
) {
    val params = draft.answer(call)
    if (params != null && ready) {
        store.answer(core, call, params, draft.attachments)
    } else if (draft.attachments.isNotEmpty() && !draft.sending && canAnswer) {
        val hint = if (call.options.isEmpty()) CallWords.FILES_NEED_WORDS else CallWords.FILES_NEED_CHOICE_OR_WORDS
        store.edit(call.id) { it.copy(problem = hint) }
        Haptics.errorReject()
    }
}

@Composable
private fun CallBottomComposer(
    store: CallStore,
    call: PersonCall,
    draft: CallDraft,
    secret: Boolean,
    canAnswer: Boolean,
    ready: Boolean,
    onSend: () -> Unit,
) {
    val hasInput = draft.typed.isNotBlank() || draft.attachments.isNotEmpty()
    CallComposer(
        text = draft.typed,
        hint = CallWords.composerHint(call, draft.chosen(call)),
        secret = secret,
        canSend = ready && hasInput,
        onText = { typed -> store.edit(call.id) { it.copy(typed = typed, problem = null) } },
        onSend = onSend,
        attachments = draft.attachments,
        onAttach = { picked ->
            store.edit(call.id) { it.copy(attachments = it.attachments + picked, problem = null) }
        },
        onRemoveAttachment = { id ->
            store.edit(call.id) {
                it.copy(attachments = it.attachments.filterNot { file -> file.id == id }, problem = null)
            }
        },
        onProblem = { message -> store.edit(call.id) { it.copy(problem = message) } },
        problem = draft.problem ?: if (!canAnswer) CallWords.NOT_CONNECTED else null,
        busy = draft.sending,
        enabled = canAnswer,
        allowSendTapWhenDim = draft.attachments.isNotEmpty() && !ready && canAnswer,
        floating = true,
        modifier = Modifier.padding(start = SikemuxSpace.s3, end = SikemuxSpace.s3, bottom = SikemuxSpace.s2h),
    )
}

@Composable
private fun CallHeader(
    title: String,
    onBack: () -> Unit,
    action: @Composable () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1),
        modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp).padding(horizontal = 6.dp),
    ) {
        IconActionButton(onClick = onBack, contentDescription = CallWords.BACK, tint = palette.ink) {
            BrandMark(vector = PhoneIcons.Back, size = 18.dp)
        }
        Text(
            text = title,
            style = typography.ui(16f, FontWeight.SemiBold),
            color = palette.ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        action()
    }
}

@Composable
private fun SnoozeAction(
    store: CallStore,
    core: String,
    call: PersonCall?,
    onBack: () -> Unit,
) {
    if (call == null || !store.canAnswer(core)) return
    if (call.snoozed) {
        UnsnoozeButton(onClick = { store.snooze(core, call, null) })
        return
    }
    var snoozing by remember(call.id) { mutableStateOf(false) }
    IconActionButton(
        onClick = { snoozing = true },
        contentDescription = "Snooze",
        tint = SikemuxTheme.palette.secondary,
    ) {
        BrandMark(vector = PhoneIcons.Clock, size = 18.dp)
    }
    if (snoozing) {
        AskSnoozeSheet(
            store = store,
            core = core,
            onDismiss = { snoozing = false },
            onPick = { until ->
                snoozing = false
                store.snooze(core, call, until)
                onBack()
            },
        )
    }
}

@Composable
private fun ReplyFailureBanner(
    problem: String,
    onDismiss: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxRadius.control)
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(horizontal = SikemuxSpace.s4, vertical = SikemuxSpace.s1)
                .clip(shape)
                .background(palette.overlay)
                .border(1.dp, palette.danger.copy(alpha = 0.5f), shape)
                .padding(horizontal = SikemuxSpace.s3, vertical = SikemuxSpace.s2),
    ) {
        Icon(PhoneIcons.Warning, contentDescription = null, tint = palette.danger, modifier = Modifier.size(15.dp))
        Text(
            text = "Your earlier reply did not reach the host: $problem",
            style = SikemuxTheme.typography.meta,
            color = palette.secondary,
            modifier = Modifier.weight(1f),
        )
        Icon(
            PhoneIcons.Close,
            contentDescription = "Dismiss",
            tint = palette.tertiary,
            modifier = Modifier.size(16.dp).clickable(role = Role.Button, onClick = onDismiss),
        )
    }
}

private const val AGE_TICK_MS = 60_000L
