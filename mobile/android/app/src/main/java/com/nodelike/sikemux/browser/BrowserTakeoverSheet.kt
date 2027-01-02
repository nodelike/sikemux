package com.nodelike.sikemux.browser

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.nodelike.sikemux.core.BrowserStreamInput
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.design.DialogBarIcons
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import kotlinx.coroutines.launch

@Immutable
data class HandBack(
    val askerName: String,
    val onDone: () -> Unit,
)

@Composable
fun BrowserTakeoverSheet(
    hub: Hub,
    core: String,
    agentId: String,
    onClose: () -> Unit,
    tabId: String? = null,
    handBack: HandBack? = null,
) {
    val scope = rememberCoroutineScope()
    val tabs = rememberBrowserTabs(hub, core, agentId, following = true, everyMs = 3_000L)
    val tabsState by tabs.state.collectAsStateWithLifecycle()
    var picked by remember { mutableStateOf(tabId) }
    var restarts by remember { mutableIntStateOf(0) }
    var showingTabs by remember { mutableStateOf(false) }
    var keyboardOpen by remember { mutableStateOf(false) }
    val empty = tabsState.listed && tabsState.tabs.isEmpty()

    val controller =
        remember(picked, empty, restarts) {
            BrowserStreamController(hub, core, picked, agentId, BrowserStreamTier.Interactive, scope)
        }
    DisposableEffect(controller, empty) {
        if (!empty) controller.start()
        onDispose { controller.stop(notifyHandback = false) }
    }
    val streamState by controller.state.collectAsStateWithLifecycle()
    val live = streamState as? BrowserStreamState.Live
    val frame = live?.frame
    LaunchedEffect(frame?.seq) {
        val shown = frame ?: return@LaunchedEffect
        shown.bitmap?.let { BrowserThumbs.keep(core, shown.tabId, it) }
    }

    fun close() {
        controller.stop(notifyHandback = false)
        onClose()
    }

    fun openNewTab() {
        scope.launch {
            val opened = runCatching { tabs.newTab() }.getOrNull() ?: return@launch
            Haptics.select()
            picked = opened
            showingTabs = false
        }
    }

    Dialog(
        onDismissRequest = ::close,
        properties = DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false),
    ) {
        DialogBarIcons()
        val palette = SikemuxTheme.palette
        Box(
            modifier =
                Modifier
                    .fillMaxSize()
                    .background(palette.ground)
                    .statusBarsPadding()
                    .navigationBarsPadding()
                    .imePadding(),
        ) {
            Column(modifier = Modifier.fillMaxSize()) {
                TakeoverTopBar(
                    url = frame?.url.orEmpty(),
                    canGoBack = frame?.canGoBack == true,
                    isLive = live != null,
                    tabCount = tabsState.tabs.size.takeIf { tabsState.listed },
                    onBack = { controller.sendInput(BrowserStreamInput.Back) },
                    onNavigate = { controller.sendInput(BrowserStreamInput.Navigate(url = it)) },
                    onReload = { controller.sendInput(BrowserStreamInput.Reload) },
                    onShowTabs = {
                        Haptics.select()
                        scope.launch { tabs.refresh() }
                        showingTabs = true
                    },
                    onClose = ::close,
                )
                if (frame?.loading == true || live?.inputPending == true) {
                    LinearProgressIndicator(
                        color = palette.accent,
                        trackColor = palette.sunken,
                        modifier = Modifier.fillMaxWidth().height(2.dp),
                    )
                } else {
                    Hairline()
                }
                TakeoverStage(
                    empty = empty,
                    streamState = streamState,
                    showKeyboardButton = !keyboardOpen,
                    onNewTab = ::openNewTab,
                    onKeyboard = { keyboardOpen = true },
                    send = controller::sendInput,
                    modifier = Modifier.weight(1f).fillMaxWidth(),
                )
                AnimatedVisibility(visible = keyboardOpen) {
                    BrowserKeyboardBar(
                        onSendText = { controller.sendInput(BrowserStreamInput.Text(it)) },
                        onSendKey = { controller.sendInput(BrowserStreamInput.Key(it)) },
                        onHide = { keyboardOpen = false },
                    )
                }
                if (handBack != null) {
                    HandBackBar(askerName = handBack.askerName) {
                        Haptics.askApprove()
                        controller.stop(notifyHandback = true)
                        handBack.onDone()
                    }
                }
            }
            if (showingTabs) {
                BrowserTabGrid(
                    core = core,
                    tabs = tabsState.tabs,
                    shownId = frame?.tabId ?: picked ?: tabsState.activeTabId,
                    canClose = tabsState.canClose,
                    onPick = {
                        picked = it
                        showingTabs = false
                    },
                    onClose = { closing ->
                        scope.launch { tabs.close(closing) }
                        if (closing == (frame?.tabId ?: picked)) {
                            picked = null
                            restarts += 1
                        }
                    },
                    onNew = ::openNewTab,
                    onDone = { showingTabs = false },
                )
            }
        }
    }
}

@Composable
private fun TakeoverStage(
    empty: Boolean,
    streamState: BrowserStreamState,
    showKeyboardButton: Boolean,
    onNewTab: () -> Unit,
    onKeyboard: () -> Unit,
    send: (BrowserStreamInput) -> Unit,
    modifier: Modifier,
) {
    val frame = (streamState as? BrowserStreamState.Live)?.frame
    val bitmap = frame?.bitmap
    Box(modifier = modifier) {
        when {
            empty -> NoTabsOpen(onNewTab = onNewTab, modifier = Modifier.fillMaxSize())
            frame != null && bitmap != null ->
                BrowserLiveViewport(frame = frame, bitmap = bitmap, send = send, modifier = Modifier.fillMaxSize())
            else -> StreamWaiting(streamState, Modifier.fillMaxSize())
        }
        if (!empty && showKeyboardButton) {
            KeyboardFab(
                onClick = onKeyboard,
                modifier = Modifier.align(Alignment.BottomEnd).padding(SikemuxSpace.s4),
            )
        }
    }
}

@Composable
private fun StreamWaiting(
    state: BrowserStreamState,
    modifier: Modifier,
) {
    val palette = SikemuxTheme.palette
    Box(contentAlignment = Alignment.Center, modifier = modifier.background(palette.sunken)) {
        if (state is BrowserStreamState.Unavailable) {
            Text(
                text = state.reason,
                style = SikemuxTheme.typography.body,
                color = palette.secondary,
                modifier = Modifier.padding(SikemuxSpace.s5),
            )
        } else {
            Column(
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
            ) {
                CircularProgressIndicator(color = palette.accent, strokeWidth = 2.dp, modifier = Modifier.size(22.dp))
                Text(text = "Opening live browser tab", style = SikemuxTheme.typography.meta, color = palette.tertiary)
            }
        }
    }
}
