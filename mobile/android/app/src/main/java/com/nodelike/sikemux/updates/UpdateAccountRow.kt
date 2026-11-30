package com.nodelike.sikemux.updates

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.BuildConfig
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.ListRow
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxChip
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

@Composable
fun UpdateAccountRow(
    state: UpdateState,
    onCheckUpdates: () -> Unit,
    onAction: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val shape = RoundedCornerShape(SikemuxRadius.rowPress)

    var wasReady by remember { mutableStateOf(state is UpdateState.ReadyToInstall) }
    val isReady = state is UpdateState.ReadyToInstall
    LaunchedEffect(isReady) {
        if (isReady && !wasReady) {
            haptics.streamDone()
        }
        wasReady = isReady
    }

    val borderColor =
        when (state) {
            is UpdateState.Available -> palette.borderSelected
            is UpdateState.ReadyToInstall -> palette.live.copy(alpha = 0.45f)
            is UpdateState.Error -> palette.danger.copy(alpha = 0.45f)
            else -> palette.border
        }

    Column(
        modifier =
            modifier
                .fillMaxWidth()
                .padding(top = SikemuxSpace.s2)
                .clip(shape)
                .background(palette.raised)
                .border(1.dp, borderColor, shape)
                .padding(horizontal = SikemuxSpace.s1, vertical = SikemuxSpace.s0),
    ) {
        UpdateAccountRowContent(
            state = state,
            onCheckUpdates = {
                haptics.select()
                onCheckUpdates()
            },
            onAction = {
                if (state is UpdateState.ReadyToInstall) {
                    haptics.askApprove()
                } else {
                    haptics.tabSwitch()
                }
                onAction()
            },
        )
        if (state is UpdateState.Downloading) {
            UpdateProgressBar(
                progress = state.progress,
                modifier = Modifier.padding(horizontal = SikemuxSpace.s2, vertical = SikemuxSpace.s1),
            )
        }
    }
}

@Composable
private fun UpdateAccountRowContent(
    state: UpdateState,
    onCheckUpdates: () -> Unit,
    onAction: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val currentVersion = "v${BuildConfig.VERSION_NAME}"
    when (state) {
        UpdateState.Idle ->
            ListRow(
                title = "Check for updates",
                detail = currentVersion,
                onClick = onCheckUpdates,
                mark = { BrandMark(PhoneIcons.Refresh, tint = palette.secondary) },
                end = { BrandMark(PhoneIcons.Chevron, size = 14.dp, tint = palette.tertiary) },
            )
        is UpdateState.Checking ->
            ListRow(
                title = "Checking for updates…",
                detail = currentVersion,
                mark = { BrandMark(PhoneIcons.Refresh, tint = palette.accent) },
                end = {
                    CircularProgressIndicator(
                        color = palette.accent,
                        strokeWidth = 2.dp,
                        modifier = Modifier.size(16.dp),
                    )
                },
            )
        is UpdateState.UpToDate ->
            ListRow(
                title = "Up to date",
                detail = "$currentVersion · Tap to check again",
                onClick = onCheckUpdates,
                mark = { BrandMark(PhoneIcons.CircleCheck, tint = palette.live) },
            )
        is UpdateState.Available -> {
            val sizeText = formatUpdateBytesMb(state.sizeBytes)
            val detail =
                if (sizeText.isNotEmpty()) "$currentVersion → v${state.version} · $sizeText" else currentVersion
            ListRow(
                title = "Update to v${state.version}",
                detail = detail,
                onClick = onAction,
                mark = { BrandMark(PhoneIcons.Download, tint = palette.accent) },
                end = { SikemuxChip(title = "Update", primary = true, onClick = onAction) },
            )
        }
        is UpdateState.Downloading -> {
            val pct = (state.progress * 100f).toInt().coerceIn(0, 100)
            val totalText = formatUpdateBytesMb(state.totalBytes)
            val detail =
                if (totalText.isNotEmpty()) {
                    "${formatUpdateBytesMb(state.bytesRead)} / $totalText · $pct%"
                } else {
                    "$pct%"
                }
            ListRow(
                title = "Downloading v${state.version}",
                detail = detail,
                mark = { BrandMark(PhoneIcons.Download, tint = palette.accent) },
            )
        }
        is UpdateState.ReadyToInstall -> {
            val play = state.source == UpdateChannelSource.PlayStore
            val title = if (play) "Restart to update" else "Install v${state.version}"
            val chipLabel = if (play) "Restart" else "Install"
            ListRow(
                title = title,
                detail = "Verified and ready",
                onClick = onAction,
                mark = { BrandMark(PhoneIcons.CircleCheck, tint = palette.live) },
                end = { SikemuxChip(title = chipLabel, primary = true, onClick = onAction) },
            )
        }
        is UpdateState.Installing ->
            ListRow(
                title = "Installing v${state.version}…",
                detail = "Follow the Android prompt",
                mark = { BrandMark(PhoneIcons.Download, tint = palette.accent) },
                end = {
                    CircularProgressIndicator(
                        color = palette.accent,
                        strokeWidth = 2.dp,
                        modifier = Modifier.size(16.dp),
                    )
                },
            )
        is UpdateState.NeedsInstallPermission ->
            ListRow(
                title = "Allow app installs",
                detail = "Enable in Settings, then return here",
                onClick = onAction,
                mark = { BrandMark(PhoneIcons.Shield, tint = palette.warn) },
                end = { SikemuxChip(title = "Settings", primary = true, onClick = onAction) },
            )
        is UpdateState.Error ->
            ListRow(
                title = "Update failed",
                detail = state.message,
                detailLines = 2,
                onClick = onCheckUpdates,
                mark = { BrandMark(PhoneIcons.CircleAlert, tint = palette.danger) },
                end = { SikemuxChip(title = "Retry", onClick = onCheckUpdates) },
            )
    }
}
