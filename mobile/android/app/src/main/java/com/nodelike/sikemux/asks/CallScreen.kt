package com.nodelike.sikemux.asks

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.nodelike.sikemux.core.CallState
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme

@Composable
fun CallScreen(
    hub: Hub,
    store: CallStore,
    core: String,
    callId: String,
    onBack: () -> Unit,
    onOpenCall: (core: String, callId: String) -> Unit,
    onOpenChat: (core: String, agentId: String) -> Unit,
    onSecure: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
    onOpenArtifact: (core: String, pageId: String, title: String) -> Unit = { _, _, _ -> },
    onOpenPlaybook: ((core: String) -> Unit)? = null,
    hostFiles: HostFiles? = null,
) {
    val pending by store.asks.collectAsStateWithLifecycle()
    val ask = pending.find(core, callId) ?: pending.findSnoozed(core, callId)
    val call = ask?.call ?: store.hostCall(core, callId)?.takeIf { it.state == CallState.OPEN }
    val latestBack by rememberUpdatedState(onBack)
    LaunchedEffect(ask == null, call == null, pending.loaded) {
        if (ask == null && call == null && pending.loaded) latestBack()
    }
    val palette = SikemuxTheme.palette
    val shownAsks =
        remember(pending.asks, ask, call, core) {
            when {
                pending.asks.any { it.core == core && it.call.id == callId } -> pending.asks
                ask != null -> listOf(ask) + pending.asks
                call != null -> {
                    val item = PendingAsk(core = core, call = call, projectName = null, hostName = null)
                    listOf(item) + pending.asks
                }
                else -> pending.asks
            }
        }
    Column(
        modifier =
            modifier
                .fillMaxSize()
                .background(palette.ground)
                .statusBarsPadding()
                .navigationBarsPadding(),
    ) {
        CallHeader(
            title = call?.let(CallWords::pageTitle).orEmpty(),
            onBack = onBack,
            action = { SnoozeAction(store, core, call, onBack) },
        )
        StoryDeckView(
            hub = hub,
            store = store,
            asks = shownAsks,
            snoozed = pending.snoozed,
            loaded = pending.loaded,
            initialCallId = callId,
            coreScope = core,
            hostFiles = hostFiles,
            onOpenChat = onOpenChat,
            onOpenArtifact = onOpenArtifact,
            onOpenCall = onOpenCall,
            onOpenPlaybook = onOpenPlaybook,
            onSecureChange = onSecure,
            modifier = Modifier.weight(1f),
        )
    }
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
internal fun ReplyFailureBanner(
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
