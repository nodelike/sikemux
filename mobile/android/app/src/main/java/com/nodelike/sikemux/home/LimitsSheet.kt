package com.nodelike.sikemux.home

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.LimitAccount
import com.nodelike.sikemux.core.LimitsState
import com.nodelike.sikemux.core.LimitsStore
import com.nodelike.sikemux.core.limitAccounts
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.WorkingSquares
import com.nodelike.sikemux.design.rememberMinuteClockMs
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.launch

private const val QUARTER_TURN = 90f

/** The Mac's Plan limits popover as a sheet: every account's session and week, and one account's page beside it. */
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
    val nowMs = rememberMinuteClockMs()
    var picked by remember(initialCoreFilter) { mutableStateOf(initialCoreFilter) }
    var opened by remember { mutableStateOf<String?>(null) }
    val host = if (hosts.size > 1) picked else hosts.firstOrNull()?.core

    LaunchedEffect(Unit) { store.refreshIfDue() }

    val accounts =
        remember(state.byHost, hosts, host) {
            limitAccounts(
                byHost = state.byHost,
                cores = host?.let(::listOf) ?: hosts.map { it.core },
                resettable = hosts.filter { it.full }.mapTo(mutableSetOf()) { it.core },
            )
        }
    val online = hosts.any { (host == null || it.core == host) && it.status.online }
    val refresh: @Composable () -> Unit = {
        LimitsRefreshButton(refreshing = state.refreshing, enabled = online) {
            scope.launch { store.refreshNow(host) }
        }
    }
    val show = { id: String? ->
        haptics.select()
        opened = id
    }

    SikemuxSheet(onDismissRequest = onDismiss) {
        BackHandler(enabled = opened != null) { opened = null }
        SheetPages(opened) { id ->
            val account = accounts.firstOrNull { it.id == id }
            if (account != null) {
                LimitsAccountPage(
                    account = account,
                    reset = state.reset,
                    nowMs = nowMs,
                    actions =
                        LimitsAccountActions(
                            onBack = { show(null) },
                            onUse = { kind -> store.hold(kind, account) },
                            onUndo = store::undoReset,
                        ),
                    refresh = refresh,
                )
            } else {
                LimitsList(
                    accounts = accounts,
                    state = state,
                    nowMs = nowMs,
                    online = online,
                    refresh = refresh,
                    onOpen = show,
                    hostBar =
                        if (hosts.size > 1) {
                            { LimitsHostFilterBar(hosts, selectedCore = picked, onSelect = { picked = it }) }
                        } else {
                            null
                        },
                )
            }
        }
    }
}

/** Slides an account's page in from the right and back out again. */
@Composable
private fun SheetPages(
    opened: String?,
    content: @Composable (String?) -> Unit,
) {
    val still = SikemuxTheme.reducedMotion
    AnimatedContent(
        targetState = opened,
        transitionSpec = {
            val side = if (targetState != null) 1 else -1
            val motion =
                if (still) {
                    EnterTransition.None togetherWith ExitTransition.None
                } else {
                    (slideInHorizontally(SikemuxMotion.fluid()) { it * side } + fadeIn(SikemuxMotion.fluid()))
                        .togetherWith(
                            slideOutHorizontally(SikemuxMotion.fluid()) { -it * side } +
                                fadeOut(SikemuxMotion.fluid()),
                        )
                }
            motion using SizeTransform(clip = false) { _, _ -> SikemuxMotion.fluid(still) }
        },
        label = "limitsPages",
    ) { content(it) }
}

@Composable
private fun LimitsList(
    accounts: List<LimitAccount>,
    state: LimitsState,
    nowMs: Long,
    online: Boolean,
    refresh: @Composable () -> Unit,
    onOpen: (String) -> Unit,
    hostBar: (@Composable () -> Unit)?,
) {
    val (shown, rest) = remember(accounts) { accounts.partition { it.hasLimits } }
    var showsRest by remember { mutableStateOf(false) }

    Column(modifier = Modifier.fillMaxWidth()) {
        LimitsTitle { if (hostBar == null && shown.isNotEmpty()) LimitColumnHeads() }
        if (hostBar != null) {
            hostBar()
            if (shown.isNotEmpty()) {
                LimitColumnHeads(Modifier.align(Alignment.End).padding(bottom = SikemuxSpace.s0))
            }
        }
        Column(
            modifier =
                Modifier
                    .fillMaxWidth()
                    .weight(1f, fill = false)
                    .verticalScroll(rememberScrollState())
                    .padding(bottom = SikemuxSpace.s1h),
        ) {
            state.problem?.takeIf(String::isNotBlank)?.let { problem ->
                Text(
                    text = problem,
                    style = SikemuxTheme.typography.ui(13f),
                    color = SikemuxTheme.palette.danger,
                    modifier = Modifier.padding(vertical = SikemuxSpace.s1h),
                )
            }
            if (accounts.isEmpty()) LimitsEmpty(refreshing = state.refreshing, online = online)
            val drawn = if (showsRest || shown.isEmpty()) shown + rest else shown
            drawn.forEach { account -> LimitRow(account, nowMs) { onOpen(account.id) } }
        }
        Hairline(modifier = Modifier.bleedAcrossSheet())
        Row(
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.fillMaxWidth().defaultMinSize(minHeight = 48.dp),
        ) {
            if (rest.isNotEmpty() && shown.isNotEmpty()) {
                RestButton(count = rest.size, open = showsRest) { showsRest = !showsRest }
            } else {
                Spacer(Modifier)
            }
            refresh()
        }
    }
}

@Composable
private fun LimitsTitle(heads: @Composable () -> Unit) {
    Row(
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().padding(bottom = SikemuxSpace.s2h),
    ) {
        Text(
            text = "Plan limits",
            style = SikemuxTheme.typography.ui(16f, FontWeight.SemiBold),
            color = SikemuxTheme.palette.ink,
            maxLines = 1,
            modifier = Modifier.semantics { heading() },
        )
        heads()
    }
}

@Composable
private fun RestButton(
    count: Int,
    open: Boolean,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val turn by animateFloatAsState(
        targetValue = if (open) QUARTER_TURN else 0f,
        animationSpec = SikemuxMotion.snappy(SikemuxTheme.reducedMotion),
        label = "limitsRest",
    )
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .clickable(
                    interactionSource = remember { MutableInteractionSource() },
                    indication = null,
                    role = Role.Button,
                    onClick = {
                        haptics.select()
                        onClick()
                    },
                ).semantics { stateDescription = if (open) "Expanded" else "Collapsed" }
                .defaultMinSize(minHeight = 48.dp),
    ) {
        BrandMark(
            vector = PhoneIcons.Chevron,
            size = 12.dp,
            tint = palette.secondary,
            modifier = Modifier.graphicsLayer { rotationZ = turn },
        )
        Text(
            text = if (count == 1) "1 more account" else "$count more accounts",
            style = SikemuxTheme.typography.ui(13f),
            color = palette.secondary,
        )
    }
}

@Composable
private fun ColumnScope.LimitsEmpty(
    refreshing: Boolean,
    online: Boolean,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier =
            Modifier
                .align(Alignment.CenterHorizontally)
                .padding(horizontal = SikemuxSpace.s5, vertical = 28.dp),
    ) {
        if (refreshing) {
            WorkingSquares()
            Text("Reading plan limits…", style = typography.ui(14f, FontWeight.Medium), color = palette.secondary)
            return@Column
        }
        BrandMark(vector = PhoneIcons.Gauge, size = 22.dp, tint = palette.tertiary)
        Text(
            text = if (online) "No plan limits yet" else "Host offline",
            style = typography.ui(15f, FontWeight.SemiBold),
            color = palette.ink,
        )
        Text(
            text =
                if (online) {
                    "Sign in to Claude, Codex, or Antigravity on your host to see its limits here."
                } else {
                    "Connect a host to see its plan limits."
                },
            style = typography.ui(13f),
            color = palette.tertiary,
            textAlign = TextAlign.Center,
        )
    }
}
