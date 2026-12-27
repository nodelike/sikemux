package com.nodelike.sikemux.dictate

import android.content.Context
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.InsetActionRow
import com.nodelike.sikemux.design.InsetCard
import com.nodelike.sikemux.design.InsetDivider
import com.nodelike.sikemux.design.LocalToast
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxChip
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import com.nodelike.sikemux.voice.OemDictationEnv
import com.nodelike.sikemux.voice.OemDictationState

/** The two HyperOS settings that decide whether dictation opens over the lock screen, one tap each. */
@Composable
internal fun HyperOsCard(
    phone: OemDictationState,
    modifier: Modifier = Modifier,
) {
    val open = settingsOpener()
    val working = phone.lockScreenVerified && !phone.lockedTileSilentlyDropped
    InsetCard(modifier) {
        if (phone.lockedTileSilentlyDropped) {
            Blocked()
            InsetDivider(insetStart = SikemuxSpace.s0)
        }
        InsetActionRow(
            title = "Lock screen permissions",
            detail = { if (working) RowDetail("Dictation opens over your lock screen.") else PermissionsToAllow() },
            end = {
                SettingEnd(
                    done = working,
                    doneText = "Working",
                    onOpen = { open(OemDictationEnv::openHyperOsOtherPermissions) },
                )
            },
        )
        InsetDivider(insetStart = SikemuxSpace.s3h)
        InsetActionRow(
            title = "Battery",
            detail =
                if (phone.batteryUnrestricted) {
                    null
                } else {
                    { RowDetail("Choose No restrictions so the mic opens at once.") }
                },
            end = {
                SettingEnd(
                    done = phone.batteryUnrestricted,
                    doneText = "No restrictions",
                    onOpen = { open(OemDictationEnv::openHyperOsBatterySettings) },
                )
            },
        )
        InsetDivider(insetStart = SikemuxSpace.s3h)
        InsetActionRow(
            title = "Autostart",
            detail = { RowDetail("Lets dictation start after the phone closes Sikemux.") },
            onClick = { open(OemDictationEnv::openHyperOsAutostart) },
            end = { BrandMark(PhoneIcons.External, size = 14.dp, tint = SikemuxTheme.palette.tertiary) },
        )
    }
}

private val LOCK_SCREEN_PERMISSIONS =
    listOf(
        "Show on Lock screen",
        "Display pop-up / Open new windows while running in the background",
        "Home screen shortcuts",
    )

@Composable
private fun PermissionsToAllow() {
    RowDetail("Allow these three:")
    LOCK_SCREEN_PERMISSIONS.forEach { name ->
        Row(horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h)) {
            RowDetail("•")
            RowDetail(name)
        }
    }
}

@Composable
private fun Blocked() {
    val palette = SikemuxTheme.palette
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().padding(horizontal = SikemuxSpace.s3h, vertical = SikemuxSpace.s3),
    ) {
        BrandMark(PhoneIcons.CircleAlert, size = 16.dp, tint = palette.warn)
        Text(
            text = "HyperOS blocked dictation on the lock screen. Allow the permissions below.",
            style = SikemuxTheme.typography.ui(13f),
            color = palette.ink,
        )
    }
}

@Composable
private fun SettingEnd(
    done: Boolean,
    doneText: String,
    onOpen: () -> Unit,
) {
    if (!done) {
        SikemuxChip(title = "Open", onClick = onOpen)
    } else {
        DoneText(doneText)
    }
}

@Composable
internal fun DoneText(text: String) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1),
    ) {
        BrandMark(PhoneIcons.Check, size = 13.dp, tint = SikemuxTheme.palette.live)
        StatusText(text)
    }
}

@Composable
private fun settingsOpener(): ((Context) -> Boolean) -> Unit {
    val context = LocalContext.current
    val haptics = LocalHaptics.current
    val toast = LocalToast.current
    return { open ->
        haptics.select()
        if (!open(context)) toast.show("Couldn't open that setting", done = false)
    }
}
