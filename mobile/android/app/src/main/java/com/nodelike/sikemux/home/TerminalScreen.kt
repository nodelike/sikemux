package com.nodelike.sikemux.home

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.ErrorKind
import com.nodelike.sikemux.core.HostCallError
import com.nodelike.sikemux.core.HostCalls
import com.nodelike.sikemux.core.HostSnapshot
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.TerminalTextParams
import com.nodelike.sikemux.core.TypeInTerminalParams
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.core.refusalKind
import com.nodelike.sikemux.core.summarizeHostStatus
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import uniffi.sikemux_mobile.ConnectionInterface
import uniffi.sikemux_mobile.MobileException

private const val MAX_TERMINAL_LINES = 500L
private const val POLL_INTERVAL_MS = 1_000L

@Stable
private class TerminalState {
    var text by mutableStateOf("")
    var lastVersion by mutableStateOf<Long?>(null)
    var ended by mutableStateOf(false)
    var sawListed by mutableStateOf(false)
    var problem by mutableStateOf<String?>(null)
    var typed by mutableStateOf("")
    var sending by mutableStateOf(false)

    suspend fun pull(
        connection: ConnectionInterface,
        session: Long,
    ): Boolean {
        val answer =
            HostCalls.invoke(
                connection = connection,
                spec = PhoneCall.TerminalText,
                params =
                    TerminalTextParams(
                        session = session,
                        sinceVersion = lastVersion,
                        maxLines = MAX_TERMINAL_LINES,
                    ),
            )
        lastVersion = answer.version
        val nextText = answer.text
        if (nextText != null && nextText != text) {
            text = nextText
        }
        return answer.running ?: true
    }

    suspend fun follow(
        hub: Hub,
        core: String,
        session: Long,
    ) {
        val connection = hub.live(core).connection ?: return
        if (ended) return
        while (currentCoroutineContext().isActive && hub.live(core).isOpen) {
            if (sawListed && !isSessionListed(hub, core, session)) {
                ended = true
                return
            }
            if (!pollOnce(connection, session)) return
            delay(POLL_INTERVAL_MS)
        }
    }

    private suspend fun pollOnce(
        connection: ConnectionInterface,
        session: Long,
    ): Boolean {
        try {
            val running = pull(connection, session)
            problem = null
            if (!running) {
                ended = true
                return false
            }
            return true
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Throwable) {
            problem = problemOf(error)
            if (stopsTerminalPolling(error)) {
                ended = true
                return false
            }
            return true
        }
    }
}

@Composable
fun TerminalScreen(
    core: String,
    session: Long,
    title: String,
    hub: Hub,
    onBack: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val scope = rememberCoroutineScope()

    DisposableEffect(hub, core) {
        val watch = hub.watch(core)
        onDispose { watch.close() }
    }

    val snapshots by hub.snapshots.collectAsState()
    val phoneOffline by hub.phoneOffline.collectAsState()
    val snapshot = snapshots[core] ?: HostSnapshot(core = core)
    val device = hub.device(core)
    val status = summarizeHostStatus(snapshot, device, phoneOffline = phoneOffline)
    val listedAgent = snapshot.view?.inbox?.agents?.firstOrNull { it.session == session }
    val currentTitle = listedAgent?.title ?: title
    val state = remember(core, session) { TerminalState() }

    LaunchedEffect(listedAgent != null) {
        if (listedAgent != null) state.sawListed = true
    }

    LaunchedEffect(core, session, snapshot.isOpen) {
        if (snapshot.isOpen) state.follow(hub, core, session)
    }

    fun sendLine() {
        val connection = hub.live(core).connection ?: return
        if (state.sending || state.ended) return
        val line = state.typed
        state.typed = ""
        state.sending = true
        state.problem = null
        haptics.tabSwitch()
        scope.launch {
            val ok = sendTerminalText(connection, session, line, state)
            state.sending = false
            if (ok) {
                runCatching { state.pull(connection, session) }
            } else {
                haptics.errorReject()
            }
        }
    }

    val canType = device?.access != DeviceAccess.WATCH && snapshot.isOpen && !state.ended

    Column(
        modifier =
            modifier
                .fillMaxSize()
                .background(palette.ground)
                .statusBarsPadding()
                .navigationBarsPadding()
                .imePadding(),
    ) {
        TerminalTopBar(title = currentTitle, onBack = onBack)
        Hairline(color = palette.border)
        Box(modifier = Modifier.weight(1f).fillMaxWidth()) {
            if (state.text.isEmpty() && !snapshot.isOpen) {
                TerminalOfflinePrompt(core = core, device = device, snapshot = snapshot, status = status, hub = hub)
            } else {
                TerminalOutput(text = state.text)
            }
        }
        if (state.problem != null || state.ended || canType) {
            TerminalBottomBar(
                problem = state.problem,
                ended = state.ended,
                canType = canType,
                typed = state.typed,
                sending = state.sending,
                onTypedChange = { state.typed = it },
                onSend = ::sendLine,
            )
        }
    }
}

@Composable
private fun TerminalTopBar(
    title: String,
    onBack: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().padding(horizontal = SikemuxSpace.s2, vertical = SikemuxSpace.s1),
    ) {
        IconActionButton(onClick = onBack, contentDescription = "Back", tint = palette.ink) {
            BrandMark(vector = PhoneIcons.Back, size = 20.dp, tint = palette.ink)
        }
        Text(
            text = title,
            style = typography.heading,
            color = palette.ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f).padding(end = SikemuxSpace.s3),
        )
    }
}

private suspend fun sendTerminalText(
    connection: ConnectionInterface,
    session: Long,
    line: String,
    state: TerminalState,
): Boolean =
    try {
        HostCalls.invoke(
            connection = connection,
            spec = PhoneCall.TypeInTerminal,
            params = TypeInTerminalParams(session = session, text = line, enter = true),
        )
        true
    } catch (cancelled: CancellationException) {
        throw cancelled
    } catch (error: Throwable) {
        if (state.typed.isEmpty()) state.typed = line
        state.problem = problemOf(error)
        false
    }

private fun isSessionListed(
    hub: Hub,
    core: String,
    session: Long,
): Boolean = hub.snapshots.value[core]?.view?.inbox?.agents?.any { it.session == session } == true

private fun stopsTerminalPolling(error: Throwable): Boolean =
    when (error) {
        is HostCallError.Refused ->
            error.kind == ErrorKind.UNKNOWN_METHOD ||
                error.detail.contains("not on this host", ignoreCase = true) ||
                error.detail.contains("pty not found", ignoreCase = true)
        is HostCallError.Unpaired, is HostCallError.Outdated -> true
        is MobileException.Refused ->
            error.refusalKind() == ErrorKind.UNKNOWN_METHOD ||
                error.detail.contains("not on this host", ignoreCase = true) ||
                error.detail.contains("pty not found", ignoreCase = true)
        is MobileException.Unpaired, is MobileException.Outdated -> true
        else -> false
    }
