package com.nodelike.sikemux.asks

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.nodelike.sikemux.core.formatAgeShort
import com.nodelike.sikemux.design.InlinePill
import com.nodelike.sikemux.design.ListRow
import com.nodelike.sikemux.design.LocalAnimationsActive
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SectionLabel
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import kotlinx.coroutines.delay

@Composable
fun CallsTab(
    store: CallStore,
    onOpen: (core: String, callId: String) -> Unit,
    modifier: Modifier = Modifier,
    core: String? = null,
    projectPath: String? = null,
) {
    val pending by store.asks.collectAsStateWithLifecycle()
    val shownAsks =
        remember(pending.asks, core, projectPath) {
            pending.asks.filter { ask ->
                (core == null || ask.core == core) &&
                    (projectPath == null || ask.call.project == projectPath)
            }
        }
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
    when {
        shownAsks.isEmpty() && pending.loaded -> NothingWaits(modifier)
        else ->
            LazyColumn(
                contentPadding =
                    PaddingValues(
                        start = SikemuxSpace.s4,
                        end = SikemuxSpace.s4,
                        bottom = SikemuxSpace.s6,
                    ),
                modifier = modifier.fillMaxSize(),
            ) {
                if (shownAsks.isNotEmpty()) {
                    item(key = "label", contentType = "section") {
                        SectionLabel(text = CallWords.TAB_TITLE, count = shownAsks.size)
                    }
                }
                items(shownAsks, key = { it.key }, contentType = { "ask" }) { ask ->
                    AskRow(
                        ask = ask,
                        nowMs = nowMs,
                        onClick = {
                            Haptics.tabSwitch()
                            onOpen(ask.core, ask.call.id)
                        },
                    )
                }
            }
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
    ListRow(
        title = CallWords.headline(ask.call),
        name = ask.call.asker.name,
        detailLines = 2,
        under = ask.projectName,
        onClick = onClick,
        mark = { AskerMark(ask.call.asker, face = ask.askerFace, asking = true, moves = ask.faceMotion) },
        end = {
            Row(
                horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                ask.hostName?.let { InlinePill(label = it, textSizeSp = HOST_TAG_SP) }
                Text(text = formatAgeShort(ask.call.raisedAt, nowMs), style = typography.meta, color = palette.warn)
            }
        },
    )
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
private const val HOST_TAG_SP = 11.5f
