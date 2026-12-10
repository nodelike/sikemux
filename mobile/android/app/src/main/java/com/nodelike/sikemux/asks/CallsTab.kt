package com.nodelike.sikemux.asks

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme

@Composable
fun CallsTab(
    hub: Hub,
    store: CallStore,
    onOpen: (core: String, callId: String) -> Unit,
    onOpenChat: (core: String, agentId: String) -> Unit,
    onOpenArtifact: (core: String, pageId: String, title: String) -> Unit,
    modifier: Modifier = Modifier,
    core: String? = null,
    projectPath: String? = null,
    projectPaths: Set<String>? = null,
    hostFiles: HostFiles? = null,
    onOpenPlaybook: ((core: String) -> Unit)? = null,
    onBack: (() -> Unit)? = null,
    onSecureChange: (Boolean) -> Unit = {},
) {
    val pending by store.asks.collectAsStateWithLifecycle()
    val inScope = { ask: PendingAsk ->
        val matchesCore = core == null || ask.core == core
        val matchesProject =
            when {
                projectPaths != null -> ask.call.project in projectPaths
                projectPath != null -> ask.call.project == projectPath
                else -> true
            }
        matchesCore && matchesProject
    }
    val shownAsks = remember(pending.asks, core, projectPath, projectPaths) { pending.asks.filter(inScope) }
    val shownSnoozed = remember(pending.snoozed, core, projectPath, projectPaths) { pending.snoozed.filter(inScope) }

    DisposableEffect(store) {
        val watches = store.watchHosts()
        onDispose { watches.close() }
    }

    StoryDeckView(
        hub = hub,
        store = store,
        asks = shownAsks,
        snoozed = shownSnoozed,
        loaded = pending.loaded,
        coreScope = core,
        hostFiles = hostFiles,
        onOpenChat = onOpenChat,
        onOpenArtifact = onOpenArtifact,
        onOpenCall = onOpen,
        onOpenPlaybook = onOpenPlaybook,
        onBack = onBack,
        onSecureChange = onSecureChange,
        modifier = modifier,
    )
}

@Composable
fun UnsnoozeButton(onClick: () -> Unit) {
    val palette = SikemuxTheme.palette
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            Modifier
                .height(30.dp)
                .clip(RoundedCornerShape(percent = 50))
                .background(palette.raised)
                .clickable(role = Role.Button, onClick = onClick)
                .padding(horizontal = SikemuxSpace.s2h),
    ) {
        Text(text = "Unsnooze", style = SikemuxTheme.typography.ui(13f, FontWeight.Medium), color = palette.secondary)
    }
}
