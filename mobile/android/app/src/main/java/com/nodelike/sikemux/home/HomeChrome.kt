package com.nodelike.sikemux.home

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.pager.PagerState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.AccountAvatar
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.LocalAnimationsActive
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.drop

@Composable
fun rememberMinuteClockMs(): Long {
    val active = LocalAnimationsActive.current
    var nowMs by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(active) {
        if (!active) return@LaunchedEffect
        nowMs = System.currentTimeMillis()
        while (true) {
            val current = System.currentTimeMillis()
            val remainder = 60_000L - (current % 60_000L)
            delay(remainder.coerceAtLeast(1_000L))
            nowMs = System.currentTimeMillis()
        }
    }
    return nowMs
}

@Composable
internal fun PagerTabSwipeHaptics(
    pagerState: PagerState,
    consumeProgrammatic: (Int) -> Boolean,
) {
    val haptics = LocalHaptics.current
    LaunchedEffect(pagerState) {
        snapshotFlow { pagerState.settledPage }
            .distinctUntilChanged()
            .drop(1)
            .collect { settled ->
                if (!consumeProgrammatic(settled)) {
                    haptics.tabSwitch()
                }
            }
    }
}

@Composable
fun HomeEmptyState(
    icon: ImageVector,
    text: String,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
        modifier = modifier.fillMaxWidth().padding(vertical = 48.dp, horizontal = SikemuxSpace.s6),
    ) {
        BrandMark(vector = icon, size = 24.dp, tint = palette.tertiary)
        Text(
            text = text,
            style = typography.meta,
            color = palette.tertiary,
            textAlign = TextAlign.Center,
        )
    }
}

@Composable
fun HomePromptState(
    icon: ImageVector,
    title: String,
    modifier: Modifier = Modifier,
    body: String? = null,
    content: (@Composable () -> Unit)? = null,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        modifier = modifier.fillMaxWidth().padding(horizontal = SikemuxSpace.s6, vertical = 48.dp),
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier =
                Modifier
                    .size(52.dp)
                    .clip(RoundedCornerShape(SikemuxRadius.card))
                    .background(palette.raised)
                    .border(1.dp, palette.border, RoundedCornerShape(SikemuxRadius.card)),
        ) {
            BrandMark(vector = icon, size = 24.dp, tint = palette.secondary)
        }
        Text(
            text = title,
            style = typography.heading,
            color = palette.ink,
            textAlign = TextAlign.Center,
        )
        if (body != null) {
            Text(
                text = body,
                style = typography.meta,
                color = palette.tertiary,
                textAlign = TextAlign.Center,
            )
        }
        content?.invoke()
    }
}

@Composable
fun DefaultAvatarButton(
    label: String?,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    imageUrl: String? = null,
) {
    val haptics = LocalHaptics.current
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            modifier
                .size(44.dp)
                .clip(CircleShape)
                .clickable(
                    role = Role.Button,
                    onClick = {
                        haptics.tabSwitch()
                        onClick()
                    },
                ),
    ) {
        AccountAvatar(
            name = label,
            imageUrl = imageUrl,
            size = 28.dp,
        )
    }
}
