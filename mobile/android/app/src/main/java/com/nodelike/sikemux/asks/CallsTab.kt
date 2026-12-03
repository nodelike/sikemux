package com.nodelike.sikemux.asks

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.nodelike.sikemux.core.formatAgeShort
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.LocalAnimationsActive
import com.nodelike.sikemux.design.LocalBottomBarClearance
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import com.nodelike.sikemux.home.AwayNoteBanner
import com.nodelike.sikemux.home.SnoozedFoldHeader
import com.nodelike.sikemux.home.formatClockShort
import kotlinx.coroutines.delay

@Composable
fun CallsTab(
    store: CallStore,
    onOpen: (core: String, callId: String) -> Unit,
    modifier: Modifier = Modifier,
    core: String? = null,
    projectPath: String? = null,
    projectPaths: Set<String>? = null,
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
    var snoozedFolded by rememberSaveable { mutableStateOf(true) }
    DisposableEffect(store) {
        val watches = store.watchHosts()
        onDispose { watches.close() }
    }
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
    val bottomClearance = LocalBottomBarClearance.current
    Column(modifier = modifier.fillMaxSize()) {
        AwayNoteBanner(store.note, modifier = Modifier.padding(horizontal = SikemuxSpace.s4))
        if (shownAsks.isEmpty() && shownSnoozed.isEmpty() && pending.loaded) {
            NothingWaits(Modifier.weight(1f).padding(bottom = bottomClearance))
            return@Column
        }
        LazyColumn(
            contentPadding =
                PaddingValues(
                    start = SikemuxSpace.s4,
                    end = SikemuxSpace.s4,
                    top = SikemuxSpace.s1,
                    bottom = SikemuxSpace.s6 + bottomClearance,
                ),
            modifier = Modifier.weight(1f),
        ) {
            itemsIndexed(shownAsks, key = { _, ask -> ask.key }, contentType = { _, _ -> "ask" }) { index, ask ->
                if (index > 0) {
                    Hairline(modifier = Modifier.padding(start = 38.dp))
                }
                AskRow(
                    ask = ask,
                    nowMs = nowMs,
                    onClick = {
                        Haptics.tabSwitch()
                        onOpen(ask.core, ask.call.id)
                    },
                )
            }
            if (shownSnoozed.isNotEmpty()) {
                item(key = "snoozed", contentType = "fold") {
                    SnoozedFoldHeader(
                        count = shownSnoozed.size,
                        folded = snoozedFolded,
                        onToggle = {
                            snoozedFolded = !snoozedFolded
                            Haptics.treeFold(!snoozedFolded)
                        },
                    )
                }
                if (!snoozedFolded) {
                    items(shownSnoozed, key = { "snoozed/${it.key}" }, contentType = { "snoozed" }) { ask ->
                        SnoozedAskRow(
                            ask = ask,
                            onClick = {
                                Haptics.tabSwitch()
                                onOpen(ask.core, ask.call.id)
                            },
                            onUnsnooze = { store.snooze(ask.core, ask.call, null) },
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun SnoozedAskRow(
    ask: PendingAsk,
    onClick: () -> Unit,
    onUnsnooze: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .alpha(0.85f)
                .clip(RoundedCornerShape(SikemuxRadius.rowPress))
                .clickable(role = Role.Button, onClick = onClick)
                .padding(horizontal = SikemuxSpace.s1, vertical = SikemuxSpace.s2),
    ) {
        Box(contentAlignment = Alignment.Center, modifier = Modifier.size(20.dp)) {
            AskerMark(ask.call.asker, face = ask.askerFace, asking = false, moves = false)
        }
        Column(verticalArrangement = Arrangement.spacedBy(2.dp), modifier = Modifier.weight(1f)) {
            Text(
                text = CallWords.title(ask.call),
                style = typography.ui(14f),
                color = palette.inkDim,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            ask.call.snoozedUntil?.let { until ->
                Text(
                    text = "Until ${formatClockShort(until)}",
                    style = typography.meta,
                    color = palette.tertiary,
                    maxLines = 1,
                )
            }
        }
        UnsnoozeButton(onClick = onUnsnooze)
    }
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

@Composable
private fun AskRow(
    ask: PendingAsk,
    nowMs: Long,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val asker = ask.call.asker.name.takeIf { it.isNotBlank() }?.let { if (it.startsWith("@")) it else "@$it" }
    val subtitle = listOfNotNull(ask.projectName?.takeIf { it.isNotBlank() }, asker).joinToString(" · ")
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(SikemuxRadius.rowPress))
                .clickable(role = Role.Button, onClick = onClick)
                .padding(horizontal = SikemuxSpace.s1, vertical = SikemuxSpace.s3),
    ) {
        Box(contentAlignment = Alignment.Center, modifier = Modifier.size(24.dp)) {
            AskerMark(ask.call.asker, face = ask.askerFace, asking = true, moves = ask.faceMotion)
        }
        Column(
            verticalArrangement = Arrangement.spacedBy(2.dp),
            modifier = Modifier.weight(1f),
        ) {
            Text(
                text = CallWords.title(ask.call),
                style = typography.row,
                color = palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (subtitle.isNotEmpty()) {
                Text(
                    text = subtitle,
                    style = typography.meta,
                    color = palette.tertiary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        Text(
            text = formatAgeShort(ask.call.raisedAt, nowMs),
            style = typography.ui(12.5f).copy(fontFeatureSettings = "tnum"),
            color = palette.warn,
            maxLines = 1,
        )
    }
}

@Composable
private fun NothingWaits(modifier: Modifier) {
    val palette = SikemuxTheme.palette
    Box(contentAlignment = Alignment.Center, modifier = modifier.fillMaxSize()) {
        Column(
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
            modifier = Modifier.padding(SikemuxSpace.s6),
        ) {
            Icon(
                imageVector = PhoneIcons.Message,
                contentDescription = null,
                tint = palette.tertiary,
                modifier = Modifier.size(28.dp),
            )
            Text(text = CallWords.NOTHING_WAITS, style = SikemuxTheme.typography.body, color = palette.secondary)
        }
    }
}

private const val AGE_TICK_MS = 60_000L
