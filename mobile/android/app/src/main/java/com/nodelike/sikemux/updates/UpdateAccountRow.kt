package com.nodelike.sikemux.updates

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.BuildConfig
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.InsetActionRow
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxChip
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
    val haptics = LocalHaptics.current

    var wasReady by remember { mutableStateOf(state is UpdateState.ReadyToInstall) }
    val isReady = state is UpdateState.ReadyToInstall
    LaunchedEffect(isReady) {
        if (isReady && !wasReady) {
            haptics.streamDone()
        }
        wasReady = isReady
    }

    Column(modifier = modifier.fillMaxWidth()) {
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
                modifier =
                    Modifier.padding(
                        start = SikemuxSpace.s3h,
                        end = SikemuxSpace.s3h,
                        bottom = SikemuxSpace.s2h,
                    ),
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
            InsetActionRow(
                title = "Check for updates",
                detail = { UpdateMonoDetail(currentVersion) },
                onClick = onCheckUpdates,
                icon = { BrandMark(PhoneIcons.Refresh, size = 18.dp, tint = palette.secondary) },
                end = { BrandMark(PhoneIcons.Chevron, size = 14.dp, tint = palette.tertiary) },
            )
        is UpdateState.Checking ->
            InsetActionRow(
                title = "Checking for updates…",
                detail = { UpdateMonoDetail(currentVersion) },
                icon = { BrandMark(PhoneIcons.Refresh, size = 18.dp, tint = palette.accent) },
                end = {
                    CircularProgressIndicator(
                        color = palette.accent,
                        strokeWidth = 2.dp,
                        modifier = Modifier.size(16.dp),
                    )
                },
            )
        is UpdateState.UpToDate ->
            InsetActionRow(
                title = "Up to date",
                detail = { UpdateDetail("$currentVersion · Tap to check again") },
                onClick = onCheckUpdates,
                icon = { BrandMark(PhoneIcons.CircleCheck, size = 18.dp, tint = palette.live) },
            )
        is UpdateState.Available -> {
            val sizeText = formatUpdateBytesMb(state.sizeBytes)
            val detail =
                if (sizeText.isNotEmpty()) "$currentVersion → v${state.version} · $sizeText" else currentVersion
            InsetActionRow(
                title = "Update to v${state.version}",
                detail = { UpdateDetail(detail) },
                onClick = onAction,
                icon = { BrandMark(PhoneIcons.Download, size = 18.dp, tint = palette.accent) },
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
            InsetActionRow(
                title = "Downloading v${state.version}",
                detail = { UpdateMonoDetail(detail) },
                icon = { BrandMark(PhoneIcons.Download, size = 18.dp, tint = palette.accent) },
            )
        }
        is UpdateState.ReadyToInstall -> {
            val play = state.source == UpdateChannelSource.PlayStore
            val title = if (play) "Restart to update" else "Install v${state.version}"
            val chipLabel = if (play) "Restart" else "Install"
            InsetActionRow(
                title = title,
                detail = { UpdateDetail("Verified and ready") },
                onClick = onAction,
                icon = { BrandMark(PhoneIcons.CircleCheck, size = 18.dp, tint = palette.live) },
                end = { SikemuxChip(title = chipLabel, primary = true, onClick = onAction) },
            )
        }
        is UpdateState.Installing ->
            InsetActionRow(
                title = "Installing v${state.version}…",
                detail = { UpdateDetail("Follow the Android prompt") },
                icon = { BrandMark(PhoneIcons.Download, size = 18.dp, tint = palette.accent) },
                end = {
                    CircularProgressIndicator(
                        color = palette.accent,
                        strokeWidth = 2.dp,
                        modifier = Modifier.size(16.dp),
                    )
                },
            )
        is UpdateState.NeedsInstallPermission ->
            InsetActionRow(
                title = "Allow app installs",
                detail = { UpdateDetail("Enable in Settings, then return here") },
                onClick = onAction,
                icon = { BrandMark(PhoneIcons.Shield, size = 18.dp, tint = palette.warn) },
                end = { SikemuxChip(title = "Settings", primary = true, onClick = onAction) },
            )
        is UpdateState.Error ->
            InsetActionRow(
                title = "Update failed",
                detail = { UpdateDetail(state.message, maxLines = 2) },
                onClick = onCheckUpdates,
                icon = { BrandMark(PhoneIcons.CircleAlert, size = 18.dp, tint = palette.danger) },
                end = { SikemuxChip(title = "Retry", onClick = onCheckUpdates) },
            )
    }
}

@Composable
private fun UpdateDetail(
    text: String,
    maxLines: Int = 1,
) {
    Text(
        text = text,
        style = SikemuxTheme.typography.ui(12f),
        color = SikemuxTheme.palette.tertiary,
        maxLines = maxLines,
        overflow = TextOverflow.Ellipsis,
    )
}

@Composable
private fun UpdateMonoDetail(text: String) {
    Text(
        text = text,
        style = SikemuxTheme.typography.mono(11.5f),
        color = SikemuxTheme.palette.tertiary,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
    )
}
