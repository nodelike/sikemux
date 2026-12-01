package com.nodelike.sikemux.asks

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.RoundedCornerShape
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
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.nodelike.sikemux.core.formatAgeShort
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.LocalAnimationsActive
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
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
                        top = SikemuxSpace.s1,
                        bottom = SikemuxSpace.s6,
                    ),
                modifier = modifier.fillMaxSize(),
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
    val asker = ask.call.asker.name.takeIf { it.isNotBlank() }?.let { if (it.startsWith("@")) it else "@$it" }
    val subtitle = listOfNotNull(ask.projectName?.takeIf { it.isNotBlank() }, asker).joinToString(" · ")
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
        verticalAlignment = Alignment.Top,
        modifier =
            Modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(SikemuxRadius.rowPress))
                .clickable(role = Role.Button, onClick = onClick)
                .padding(horizontal = SikemuxSpace.s1, vertical = SikemuxSpace.s3),
    ) {
        Box(contentAlignment = Alignment.Center, modifier = Modifier.padding(top = 1.dp).size(24.dp)) {
            AskerMark(ask.call.asker, face = ask.askerFace, asking = true, moves = ask.faceMotion)
        }
        Column(
            verticalArrangement = Arrangement.spacedBy(2.dp),
            modifier = Modifier.weight(1f),
        ) {
            Text(
                text = CallWords.headline(ask.call),
                style = typography.row,
                color = palette.ink,
                maxLines = 2,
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
            modifier = Modifier.padding(top = 2.dp),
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
