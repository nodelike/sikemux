package com.nodelike.sikemux.dictate

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxChip
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

/** Says so above home when HyperOS swallowed a tap on the lock screen's Dictate tile. */
@Composable
fun LockScreenBlockedHost(
    deps: DictateDeps,
    onHome: Boolean,
    homeTheme: @Composable (content: @Composable () -> Unit) -> Unit,
    onFix: () -> Unit,
    content: @Composable () -> Unit,
) {
    var looks by remember { mutableIntStateOf(0) }
    var blocked by remember { mutableStateOf(false) }
    LifecycleEventEffect(Lifecycle.Event.ON_RESUME) { looks++ }
    LaunchedEffect(looks) {
        val stage = deps.stage()
        blocked = stage?.blockedBanner ?: deps.plumbing.oemStore.hasUnseenDrop()
    }
    val seen = {
        deps.plumbing.oemStore.markDropSeen()
        blocked = false
    }
    val shown = blocked && onHome
    Column(Modifier.fillMaxSize()) {
        if (shown) {
            homeTheme {
                Box(Modifier.fillMaxWidth().background(SikemuxTheme.palette.ground).statusBarsPadding()) {
                    BlockedBanner(
                        onFix = {
                            seen()
                            onFix()
                        },
                        onDismiss = seen,
                    )
                }
            }
        }
        // The banner has already cleared the status bar for the screen under it.
        val clearedAbove = if (shown) WindowInsets.statusBars else WindowInsets(0)
        Box(Modifier.weight(1f).fillMaxWidth().consumeWindowInsets(clearedAbove)) { content() }
    }
}

@Composable
private fun BlockedBanner(
    onFix: () -> Unit,
    onDismiss: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val shape = RoundedCornerShape(SikemuxRadius.control)
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .padding(horizontal = SikemuxSpace.s4, vertical = SikemuxSpace.s1h)
                .fillMaxWidth()
                .clip(shape)
                .background(palette.raised)
                .border(1.dp, palette.border, shape)
                .padding(
                    start = SikemuxSpace.s3,
                    end = SikemuxSpace.s1h,
                    top = SikemuxSpace.s2,
                    bottom = SikemuxSpace.s2,
                ),
    ) {
        BrandMark(PhoneIcons.CircleAlert, size = 16.dp, tint = palette.warn)
        Text(
            text = "HyperOS blocked dictation on your lock screen",
            style = SikemuxTheme.typography.ui(13.5f),
            color = palette.ink,
            modifier = Modifier.weight(1f),
        )
        SikemuxChip(
            title = "Fix",
            onClick = {
                haptics.select()
                onFix()
            },
        )
        Box(
            contentAlignment = Alignment.Center,
            modifier =
                Modifier
                    .size(32.dp)
                    .clip(CircleShape)
                    .clickable(
                        role = Role.Button,
                        onClick = {
                            haptics.select()
                            onDismiss()
                        },
                    ).semantics { contentDescription = "Dismiss" },
        ) {
            BrandMark(PhoneIcons.Close, size = 13.dp, tint = palette.tertiary)
        }
    }
}
