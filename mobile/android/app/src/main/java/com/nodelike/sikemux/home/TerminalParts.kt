package com.nodelike.sikemux.home

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.HostSnapshot
import com.nodelike.sikemux.core.HostStatusSummary
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.OutdatedSide
import com.nodelike.sikemux.core.PairedDevice
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.WorkingSquares
import com.nodelike.sikemux.haptics.LocalHaptics

@Composable
internal fun TerminalOutput(text: String) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val verticalScroll = rememberScrollState()
    val horizontalScroll = rememberScrollState()
    var followBottom by remember { mutableStateOf(true) }

    LaunchedEffect(verticalScroll.value, verticalScroll.maxValue) {
        followBottom = verticalScroll.maxValue == 0 || verticalScroll.maxValue - verticalScroll.value <= 48
    }

    LaunchedEffect(text) {
        if (followBottom) {
            verticalScroll.scrollTo(verticalScroll.maxValue)
        }
    }

    SelectionContainer(
        modifier =
            Modifier
                .fillMaxSize()
                .verticalScroll(verticalScroll)
                .horizontalScroll(horizontalScroll)
                .padding(12.dp),
    ) {
        Text(
            text = text,
            style = typography.mono,
            color = palette.ink,
            softWrap = false,
        )
    }
}

@Composable
internal fun TerminalOfflinePrompt(
    core: String,
    device: PairedDevice?,
    snapshot: HostSnapshot,
    status: HostStatusSummary,
    hub: Hub,
) {
    val haptics = LocalHaptics.current
    val hostName = device?.displayName ?: "this host"
    val hostKind = resolveHostKind(snapshot.view?.hostKind, snapshot.hostInfo?.kind, device?.hostKind)
    val connecting = status.connecting && status.problem == null && status.outdated == null && !status.unpaired
    if (connecting) {
        HomePromptState(
            icon = hostKindIcon(hostKind),
            title = "Connecting to $hostName",
            body = status.line,
            modifier = Modifier.fillMaxSize(),
        ) {
            WorkingSquares()
        }
        return
    }
    val (title, body) =
        when (status.outdated) {
            OutdatedSide.Host -> "This host needs a newer Sikemux" to null
            OutdatedSide.Phone -> "Update this app" to "This host runs a newer Sikemux."
            null ->
                if (status.unpaired) {
                    "Not paired with $hostName" to "Connect to this host again to view its terminals."
                } else {
                    "Can't reach $hostName" to
                        (status.problem ?: "It may be asleep, offline, or have remote access turned off.")
                }
        }
    HomePromptState(
        icon = if (status.outdated != null) PhoneIcons.Download else hostKindIcon(hostKind),
        title = title,
        body = body,
        modifier = Modifier.fillMaxSize(),
    ) {
        if (status.outdated == null && !status.unpaired) {
            ActionButton(
                title = "Try again",
                onClick = {
                    haptics.tabSwitch()
                    hub.retry(core)
                },
            )
        }
    }
}

@Composable
internal fun TerminalBottomBar(
    problem: String?,
    ended: Boolean,
    canType: Boolean,
    typed: String,
    sending: Boolean,
    onTypedChange: (String) -> Unit,
    onSend: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Column(modifier = Modifier.fillMaxWidth().background(palette.ground)) {
        if (problem != null) {
            Text(
                text = problem,
                style = typography.meta,
                color = palette.danger,
                modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 6.dp),
            )
        } else if (ended) {
            Text(
                text = "Terminal closed",
                style = typography.meta,
                color = palette.tertiary,
                modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp),
            )
        }
        if (canType) {
            Hairline(color = palette.border)
            TerminalInputBar(
                typed = typed,
                sending = sending,
                onTypedChange = onTypedChange,
                onSend = onSend,
            )
        }
    }
}

@Composable
private fun TerminalInputBar(
    typed: String,
    sending: Boolean,
    onTypedChange: (String) -> Unit,
    onSend: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    var focused by remember { mutableStateOf(false) }
    val shape = RoundedCornerShape(SikemuxRadius.control)

    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(start = 10.dp, end = 10.dp, top = 8.dp, bottom = 6.dp)
                .clip(shape)
                .background(palette.composer)
                .border(1.dp, if (focused) palette.borderSelected else palette.border, shape)
                .padding(8.dp),
    ) {
        BasicTextField(
            value = typed,
            onValueChange = onTypedChange,
            enabled = !sending,
            singleLine = true,
            textStyle = typography.mono.copy(color = palette.ink),
            cursorBrush = SolidColor(palette.accent),
            keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, imeAction = ImeAction.Send),
            keyboardActions = KeyboardActions(onSend = { onSend() }),
            decorationBox = { inner ->
                Box(modifier = Modifier.padding(start = 6.dp)) {
                    if (typed.isEmpty()) {
                        Text(
                            text = "Type into the terminal",
                            style = typography.mono,
                            color = palette.tertiary,
                        )
                    }
                    inner()
                }
            },
            modifier = Modifier.weight(1f).onFocusChanged { focused = it.isFocused },
        )
        Box(
            contentAlignment = Alignment.Center,
            modifier =
                Modifier
                    .size(34.dp)
                    .alpha(if (sending) 0.28f else 1f)
                    .clip(CircleShape)
                    .background(palette.ink)
                    .semantics { contentDescription = "Send" }
                    .clickable(enabled = !sending, role = Role.Button, onClick = onSend),
        ) {
            if (sending) {
                CircularProgressIndicator(
                    color = palette.ground,
                    strokeWidth = 2.dp,
                    modifier = Modifier.size(16.dp),
                )
            } else {
                BrandMark(vector = PhoneIcons.ArrowUp, size = 16.dp, tint = palette.ground)
            }
        }
    }
}
