package com.nodelike.sikemux.asks

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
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
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.nodelike.sikemux.core.CallState
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.Hub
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
            onBack = onBack,
            onSecureChange = onSecure,
            modifier = Modifier.weight(1f),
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
