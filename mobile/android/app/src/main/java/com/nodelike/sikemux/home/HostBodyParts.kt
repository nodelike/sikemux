package com.nodelike.sikemux.home

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.asks.CallWords
import com.nodelike.sikemux.core.AccountHostDescriptor
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.HostJoinState
import com.nodelike.sikemux.core.HostJoins
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.OutdatedSide
import com.nodelike.sikemux.core.ProjectInfo
import com.nodelike.sikemux.core.formatAgeShort
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.ListRow
import com.nodelike.sikemux.design.LocalBottomBarClearance
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.WorkingSquares
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.delay

@Composable
internal fun ProjectHeader(
    title: String,
    subtitle: String,
    provider: String?,
    pickable: Boolean,
    onPick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Column(
        modifier = Modifier.fillMaxWidth().padding(horizontal = SikemuxSpace.s4, vertical = SikemuxSpace.s1h),
    ) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
            verticalAlignment = Alignment.CenterVertically,
            modifier = if (pickable) Modifier.clickable(role = Role.Button, onClick = onPick) else Modifier,
        ) {
            Text(
                text = title,
                style = typography.heading,
                color = palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (provider != null) AgentFaceMark(provider = provider, size = 18.dp)
            if (pickable) {
                BrandMark(
                    vector = PhoneIcons.Chevron,
                    size = 14.dp,
                    tint = palette.tertiary,
                    modifier = Modifier.rotate(90f),
                )
            }
        }
        if (subtitle.isNotBlank()) {
            Text(
                text = subtitle,
                style = typography.meta,
                color = palette.tertiary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.padding(top = 2.dp),
            )
        }
    }
}

@Composable
internal fun HostWithoutSnapshot(
    entry: UnifiedHostEntry,
    hub: Hub,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current
    val outdated = entry.status.outdated
    if (entry.connecting && entry.status.problem == null) {
        Box(contentAlignment = Alignment.Center, modifier = modifier.fillMaxSize()) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                WorkingSquares()
                Text(text = "Reaching ${entry.name}…", style = typography.meta, color = palette.tertiary)
            }
        }
        return
    }
    val (title, body) =
        when (outdated) {
            OutdatedSide.Host -> "This host needs a newer Sikemux" to null
            OutdatedSide.Phone -> "Update this app" to "This host runs a newer Sikemux."
            null -> "Can't reach ${entry.name}" to "It may be asleep, offline, or have remote access turned off."
        }
    HomePromptState(
        icon = hostKindIcon(entry.hostKind),
        title = title,
        body = body,
        modifier = modifier.fillMaxSize(),
    ) {
        if (outdated == null) {
            ActionButton(
                title = "Try again",
                onClick = {
                    haptics.tabSwitch()
                    hub.retry(entry.core)
                },
            )
        }
    }
}

@Composable
internal fun UnpairedAccountHostBody(
    host: AccountHostInfo,
    hostJoins: HostJoins?,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current
    val joinStates by (hostJoins?.states?.collectAsState() ?: remember { mutableStateOf(emptyMap()) })
    val join = joinStates[host.key]
    val joining = join as? HostJoinState.Joining
    val failure = (join as? HostJoinState.Stopped)?.failure
    var asking by remember(joining?.dialingSinceMs) { mutableStateOf(false) }

    LaunchedEffect(joining?.dialingSinceMs) {
        val sinceMs = joining?.dialingSinceMs ?: return@LaunchedEffect
        val waitMs = (sinceMs + HostJoins.ASKING_AFTER_MS - System.currentTimeMillis()).coerceAtLeast(0L)
        if (waitMs > 0L) delay(waitMs)
        asking = true
    }

    if (joining != null) {
        Box(contentAlignment = Alignment.Center, modifier = modifier.fillMaxSize().navigationBarsPadding()) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                WorkingSquares()
                Text(
                    text = if (asking) "Waiting for ${host.name} to allow this phone" else "Reaching ${host.name}…",
                    style = typography.meta,
                    color = palette.tertiary,
                )
            }
        }
        return
    }

    HomePromptState(
        icon = PhoneIcons.Laptop,
        title = failure?.title ?: "Can't reach ${host.name}",
        body = failure?.detail ?: "It may be asleep, offline, or have remote access turned off.",
        modifier = modifier.fillMaxSize().navigationBarsPadding(),
    ) {
        ActionButton(
            title = "Try again",
            onClick = {
                haptics.tabSwitch()
                hostJoins?.retry(AccountHostDescriptor(key = host.key, name = host.name))
            },
        )
    }
}

@Composable
internal fun DefaultSingleHostAsksTab(
    entry: UnifiedHostEntry,
    view: DeviceView,
    scope: ProjectInfo?,
    nowMs: Long,
    onOpenAsk: (core: String, callId: String) -> Unit,
) {
    val openCalls =
        remember(view, scope) {
            openCallsOf(view)
                .filter { call -> scope == null || call.project == scope.path || call.project == scope.id }
                .sortedByDescending { it.raisedAt }
        }
    if (openCalls.isEmpty()) {
        HomeEmptyState(icon = PhoneIcons.Message, text = "Nothing waits on you.")
        return
    }
    val bottomClearance = LocalBottomBarClearance.current
    Column(
        modifier =
            Modifier
                .fillMaxSize()
                .verticalScroll(rememberScrollState())
                .padding(
                    start = SikemuxSpace.s4,
                    end = SikemuxSpace.s4,
                    top = SikemuxSpace.s2,
                    bottom = SikemuxSpace.s6 + bottomClearance,
                ),
    ) {
        openCalls.forEach { call ->
            ListRow(
                title = CallWords.title(call),
                name = call.asker.name,
                place = view.workspace.projects.firstOrNull { it.path == call.project }?.name,
                mark = {
                    AgentFaceMark(
                        provider = call.asker.cli,
                        chief = call.asker.chief == true,
                        size = 20.dp,
                        agentId = call.asker.agentId,
                        view = view,
                        asking = true,
                    )
                },
                end = {
                    Text(
                        text = formatAgeShort(call.raisedAt, nowMs),
                        style = SikemuxTheme.typography.ui(12f).copy(fontFeatureSettings = "tnum"),
                        color = SikemuxTheme.palette.warn,
                    )
                },
                onClick = { onOpenAsk(entry.core, call.id) },
            )
        }
    }
}
