package com.nodelike.sikemux.home

import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.core.LimitsState
import com.nodelike.sikemux.core.LimitsStore
import com.nodelike.sikemux.core.flattenLimitsForDisplay
import com.nodelike.sikemux.core.formatAgeShort
import com.nodelike.sikemux.core.groupLimitsForDisplay
import com.nodelike.sikemux.core.orderedWindows
import com.nodelike.sikemux.core.railLimitWindows
import com.nodelike.sikemux.core.totalResetsLeft
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.InsetCard
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxChip
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

private const val MINUTE_TICK_MS = 60_000L

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun LimitsSheet(
    store: LimitsStore,
    hosts: List<UnifiedHostEntry>,
    initialCoreFilter: String?,
    onDismiss: () -> Unit,
) {
    val state by store.state.collectAsState()
    val scope = rememberCoroutineScope()
    val haptics = LocalHaptics.current

    var hostFilter by remember(initialCoreFilter, hosts.size) {
        mutableStateOf(if (hosts.size > 1) initialCoreFilter else hosts.firstOrNull()?.core)
    }
    var expandedKey by remember { mutableStateOf<String?>(null) }
    var armedResetKey by remember { mutableStateOf<String?>(null) }
    var nowMs by remember { mutableLongStateOf(System.currentTimeMillis()) }

    LaunchedEffect(Unit) {
        store.clearFeedback()
        store.refreshIfDue()
    }
    LaunchedEffect(Unit) {
        while (true) {
            delay(MINUTE_TICK_MS)
            nowMs = System.currentTimeMillis()
        }
    }

    val effectiveFilter = if (hosts.size > 1) hostFilter else hosts.firstOrNull()?.core
    val devices = remember(hosts) { hosts.map { it.device } }
    val groups =
        remember(state.byHost, devices, effectiveFilter) {
            groupLimitsForDisplay(state.byHost, devices, effectiveFilter)
        }
    val entries = remember(groups) { flattenLimitsForDisplay(groups) }
    val windowsByKey =
        remember(entries, nowMs) {
            entries.associate { it.key to orderedWindows(it.item.account, nowMs) }
        }
    val railByKey =
        remember(windowsByKey) {
            windowsByKey.mapValues { railLimitWindows(it.value) }
        }
    val twoRulers = remember(railByKey) { railByKey.values.any { it.size > 1 } }
    val resetsLeft = remember(entries) { totalResetsLeft(entries) }
    val hasOnlineTarget =
        remember(hosts, effectiveFilter) {
            hosts.any { host ->
                (effectiveFilter == null || host.core == effectiveFilter) && host.status.online
            }
        }
    val subtitle =
        remember(state, effectiveFilter, hasOnlineTarget, nowMs) {
            resolveLimitsSubtitle(state, effectiveFilter, hasOnlineTarget, nowMs)
        }

    SikemuxSheet(
        onDismissRequest = onDismiss,
        header = {
            LimitsCompactHeader(
                subtitle = subtitle,
                resetsLeft = resetsLeft,
                refreshing = state.refreshing,
                canRefresh = hasOnlineTarget && !state.refreshing,
                onRefresh = {
                    haptics.select()
                    armedResetKey = null
                    scope.launch { store.refreshNow(effectiveFilter) }
                },
            )
            if (hosts.size > 1) {
                LimitsHostFilterBar(
                    hosts = hosts,
                    selectedCore = hostFilter,
                    onSelect = { next ->
                        expandedKey = null
                        armedResetKey = null
                        hostFilter = next
                    },
                )
            }
        },
    ) {
        Column(
            modifier =
                Modifier
                    .fillMaxWidth()
                    .verticalScroll(rememberScrollState())
                    .padding(bottom = SikemuxSpace.s4),
        ) {
            val problem = state.problem
            if (!problem.isNullOrBlank()) {
                Text(
                    text = problem,
                    style = SikemuxTheme.typography.meta,
                    color = SikemuxTheme.palette.danger,
                    modifier = Modifier.padding(bottom = SikemuxSpace.s2),
                )
            }

            if (entries.isEmpty()) {
                LimitsEmptyState(
                    refreshing = state.refreshing,
                    hasOnlineTarget = hasOnlineTarget,
                    onRetry = {
                        haptics.select()
                        scope.launch { store.refreshNow(effectiveFilter) }
                    },
                )
            } else {
                Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    entries.forEach { entry ->
                        val isExpanded = expandedKey == entry.key
                        LimitsAccountItem(
                            entry = entry,
                            windows = windowsByKey[entry.key].orEmpty(),
                            railWindows = railByKey[entry.key].orEmpty(),
                            twoRulers = twoRulers,
                            expanded = isExpanded,
                            state = state,
                            nowMs = nowMs,
                            armedResetKey = armedResetKey,
                            onToggleExpand = {
                                armedResetKey = null
                                expandedKey = if (isExpanded) null else entry.key
                            },
                            onArmReset = { armedResetKey = it },
                            onConfirmReset = { item, kind ->
                                scope.launch {
                                    store.useReset(item.core, item.account.launcher, kind.id)
                                }
                            },
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun LimitsCompactHeader(
    subtitle: String,
    resetsLeft: Long,
    refreshing: Boolean,
    canRefresh: Boolean,
    onRefresh: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val reduced = SikemuxTheme.reducedMotion
    val pxHeight = with(LocalDensity.current) { 1f.toDp() }
    val rotation =
        if (refreshing && !reduced) {
            val transition = rememberInfiniteTransition(label = "limitsRefresh")
            transition.animateFloat(
                initialValue = 0f,
                targetValue = 360f,
                animationSpec =
                    infiniteRepeatable(
                        animation = tween(durationMillis = 900, easing = LinearEasing),
                        repeatMode = RepeatMode.Restart,
                    ),
                label = "limitsRefreshSpin",
            ).value
        } else {
            0f
        }

    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().padding(bottom = SikemuxSpace.s2),
    ) {
        Text(
            text = "LIMITS",
            style = typography.ui(10.5f, FontWeight.SemiBold).copy(letterSpacing = 0.85.sp),
            color = palette.inkDim,
            maxLines = 1,
        )
        Box(
            modifier =
                Modifier
                    .weight(1f)
                    .height(pxHeight)
                    .background(palette.border),
        )
        if (resetsLeft > 0L) {
            val resetsLabel = if (resetsLeft == 1L) "1 reset" else "$resetsLeft resets"
            val badgeShape = RoundedCornerShape(SikemuxRadius.inlinePill)
            Box(
                modifier =
                    Modifier
                        .clip(badgeShape)
                        .border(1.dp, palette.border, badgeShape)
                        .padding(horizontal = 6.dp, vertical = 2.dp),
            ) {
                Text(
                    text = resetsLabel,
                    style = typography.ui(11f, FontWeight.Medium).copy(fontFeatureSettings = "tnum"),
                    color = palette.secondary,
                    maxLines = 1,
                )
            }
        }
        Text(
            text = subtitle,
            style = typography.ui(11.5f),
            color = palette.tertiary,
            maxLines = 1,
        )
        IconActionButton(
            onClick = onRefresh,
            contentDescription = "Refresh usage limits",
            enabled = canRefresh,
            tint = if (refreshing) palette.secondary else palette.tertiary,
            modifier = Modifier.size(34.dp),
        ) {
            BrandMark(
                vector = PhoneIcons.Refresh,
                size = 16.dp,
                tint = if (refreshing) palette.secondary else palette.tertiary,
                modifier = Modifier.graphicsLayer { rotationZ = rotation },
            )
        }
    }
}

@Composable
private fun LimitsEmptyState(
    refreshing: Boolean,
    hasOnlineTarget: Boolean,
    onRetry: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography

    InsetCard {
        Column(
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
            modifier = Modifier.fillMaxWidth().padding(horizontal = SikemuxSpace.s5, vertical = SikemuxSpace.s6),
        ) {
            if (refreshing) {
                CircularProgressIndicator(
                    color = palette.secondary,
                    strokeWidth = 2.dp,
                    modifier = Modifier.size(22.dp),
                )
                Spacer(modifier = Modifier.height(2.dp))
                Text(
                    text = "Reading usage limits…",
                    style = typography.ui(14f, FontWeight.Medium),
                    color = palette.secondary,
                )
            } else {
                Box(contentAlignment = Alignment.Center, modifier = Modifier.size(32.dp)) {
                    BrandMark(vector = PhoneIcons.Gauge, size = 22.dp, tint = palette.tertiary)
                }
                Text(
                    text = if (hasOnlineTarget) "No usage limits yet" else "Host offline",
                    style = typography.ui(15f, FontWeight.SemiBold),
                    color = palette.ink,
                )
                Text(
                    text =
                        if (hasOnlineTarget) {
                            "Sign in to Claude, Codex, or Antigravity on your Mac to track quotas here."
                        } else {
                            "Connect a host to view live usage limits."
                        },
                    style = typography.meta,
                    color = palette.tertiary,
                    textAlign = TextAlign.Center,
                )
                if (hasOnlineTarget) {
                    Spacer(modifier = Modifier.height(4.dp))
                    SikemuxChip(title = "Refresh", onClick = onRetry)
                }
            }
        }
    }
}

private fun resolveLimitsSubtitle(
    state: LimitsState,
    coreFilter: String?,
    hasOnlineTarget: Boolean,
    nowMs: Long,
): String {
    if (state.refreshing) return "Refreshing…"
    val readAt = state.latestReadAtMs(coreFilter)
    if (readAt != null) {
        val age = formatAgeShort(readAt, nowMs)
        return if (age == "now") "Updated just now" else "Updated $age ago"
    }
    return if (hasOnlineTarget) "Waiting for reading" else "Host offline"
}
