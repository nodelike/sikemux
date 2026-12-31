package com.nodelike.sikemux.home

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.AccountHostDescriptor
import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.DeviceInfo
import com.nodelike.sikemux.core.HostJoins
import com.nodelike.sikemux.core.PairingLink
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.ButtonKind
import com.nodelike.sikemux.design.SectionLabel
import com.nodelike.sikemux.design.SegmentedTrack
import com.nodelike.sikemux.design.SikemuxChip
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.TrackOption
import com.nodelike.sikemux.design.TrackOptions
import com.nodelike.sikemux.haptics.LocalHaptics

private val HOST_CODE_PATTERN = Regex("""^[A-Z0-9]{4}-?[A-Z0-9]{4}$""")

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun PairByCodeSection(
    hostJoins: HostJoins?,
    onHostSignInCode: (code: String, serverOrigin: String?) -> Unit,
    onScanQr: (() -> Unit)?,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current
    var input by remember { mutableStateOf("") }
    var status by remember { mutableStateOf<Pair<String, Boolean>?>(null) }

    fun submitCode() {
        val raw = input.trim()
        if (raw.isEmpty()) return
        when (val parsed = PairingLink.parse(raw)) {
            is PairingLink.HostPair -> {
                hostJoins?.retry(AccountHostDescriptor(key = parsed.core, name = parsed.name ?: "Host"))
                haptics.askApprove()
                status = "Connecting to ${parsed.name ?: parsed.core.take(8)}..." to false
                input = ""
            }
            is PairingLink.HostSignIn -> {
                val code = parsed.code
                if (code != null) {
                    haptics.askApprove()
                    onHostSignInCode(code, parsed.serverOrigin)
                    input = ""
                } else {
                    haptics.errorReject()
                    status = "Paste a Sikemux pair link or 8-character host code." to true
                }
            }
            else -> {
                val normalized = raw.uppercase()
                if (HOST_CODE_PATTERN.matches(normalized)) {
                    haptics.askApprove()
                    onHostSignInCode(normalized, null)
                    input = ""
                } else {
                    haptics.errorReject()
                    status = "Paste a Sikemux pair link or 8-character host code." to true
                }
            }
        }
    }

    SectionLabel(text = "Pair another host")
    val fieldShape = RoundedCornerShape(SikemuxRadius.row)
    Box(
        contentAlignment = Alignment.CenterStart,
        modifier =
            Modifier
                .fillMaxWidth()
                .height(44.dp)
                .clip(fieldShape)
                .background(palette.sunken)
                .border(1.dp, palette.border, fieldShape)
                .padding(horizontal = SikemuxSpace.s3h),
    ) {
        if (input.isEmpty()) {
            Text(text = "Pair link or code (ABCD-EFGH)", style = typography.ui(14.5f), color = palette.tertiary)
        }
        BasicTextField(
            value = input,
            onValueChange = {
                input = it
                status = null
            },
            singleLine = true,
            textStyle = typography.mono(13.5f).copy(color = palette.ink),
            cursorBrush = SolidColor(palette.accent),
            keyboardOptions = KeyboardOptions(imeAction = ImeAction.Go),
            keyboardActions = KeyboardActions(onGo = { submitCode() }),
            modifier = Modifier.fillMaxWidth(),
        )
    }
    FlowRow(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier = Modifier.padding(top = SikemuxSpace.s2),
    ) {
        SikemuxChip(title = "Connect", primary = true, enabled = input.isNotBlank(), onClick = ::submitCode)
        if (onScanQr != null) {
            SikemuxChip(
                title = "Scan QR",
                onClick = {
                    haptics.tabSwitch()
                    onScanQr()
                },
            )
        }
    }
    val currentStatus = status
    if (currentStatus != null) {
        Text(
            text = currentStatus.first,
            style = typography.meta,
            color = if (currentStatus.second) palette.danger else palette.live,
            modifier = Modifier.padding(top = SikemuxSpace.s2),
        )
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun DeviceAccessSheet(
    device: DeviceInfo,
    onChangeAccess: (DeviceAccess?) -> Unit,
    onDismiss: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current
    val options =
        remember {
            TrackOptions(
                listOf(
                    TrackOption(DeviceAccess.FULL, "Full control"),
                    TrackOption(DeviceAccess.WATCH, "Watch only"),
                ),
            )
        }

    SikemuxSheet(onDismissRequest = onDismiss) {
        Column(verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3), modifier = Modifier.fillMaxWidth()) {
            Text(
                text = device.name.ifBlank { "Unnamed phone" },
                style = typography.heading,
                color = palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            SegmentedTrack(
                options = options,
                selectedValue = device.access,
                onSelect = { next ->
                    haptics.tabSwitch()
                    onChangeAccess(next)
                },
            )
            Text(
                text =
                    if (device.access == DeviceAccess.FULL) {
                        "Start chats, answer agents, type in terminals"
                    } else {
                        "See chats and terminals, answer what agents ask"
                    },
                style = typography.meta,
                color = palette.tertiary,
            )
            ActionButton(
                title = "Remove from this host",
                kind = ButtonKind.Danger,
                onClick = {
                    haptics.askDeny()
                    onChangeAccess(null)
                },
            )
        }
    }
}
