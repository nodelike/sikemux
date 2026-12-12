package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.ButtonKind
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SheetLabel
import com.nodelike.sikemux.design.SheetMenuItem
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import kotlinx.coroutines.launch

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun RecentSheet(
    prompts: List<String>,
    onDismiss: () -> Unit,
    onPick: (String) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val recent = remember(prompts) { prompts.asReversed().take(MAX_RECENT_PROMPTS) }

    SikemuxSheet(
        onDismissRequest = onDismiss,
        header = { SheetLabel(text = "Sent in this chat") },
    ) {
        Column(
            verticalArrangement = Arrangement.spacedBy(2.dp),
            modifier = Modifier.fillMaxWidth().verticalScroll(rememberScrollState()),
        ) {
            recent.forEach { prompt ->
                Row(
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                    verticalAlignment = Alignment.Top,
                    modifier =
                        Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(SikemuxRadius.rowPress))
                            .clickable {
                                Haptics.tabSwitch()
                                onPick(prompt)
                                onDismiss()
                            }
                            .padding(horizontal = 8.dp, vertical = 11.dp),
                ) {
                    BrandMark(
                        vector = PhoneIcons.Clock,
                        size = 15.dp,
                        tint = palette.inkFaint,
                        modifier = Modifier.padding(top = 2.dp),
                    )
                    Text(
                        text = prompt,
                        style = typography.ui(14.5f),
                        color = palette.secondary,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                }
            }
        }
    }
}

private const val MAX_RECENT_PROMPTS = 20

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ChatMenuSheet(
    agentName: String,
    hostName: String,
    onDismiss: () -> Unit,
    onFind: (() -> Unit)? = null,
    onRecent: (() -> Unit)? = null,
    onAway: (() -> Unit)? = null,
    onCopyLink: () -> Unit,
    onStopChat: (suspend () -> Boolean)? = null,
    onStopped: () -> Unit = {},
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val scope = rememberCoroutineScope()
    var confirming by remember { mutableStateOf(false) }
    var stopping by remember { mutableStateOf(false) }

    SikemuxSheet(onDismissRequest = onDismiss) {
        if (confirming && onStopChat != null) {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp), modifier = Modifier.fillMaxWidth()) {
                Text(text = "Stop this chat?", style = typography.heading, color = palette.ink)
                Text(
                    text = "$agentName stops and closes on $hostName, along with anything it still has running.",
                    style = typography.ui(14f),
                    color = palette.tertiary,
                )
                Spacer(modifier = Modifier.height(4.dp))
                ActionButton(
                    title = if (stopping) "Stopping…" else "Stop chat",
                    kind = ButtonKind.Danger,
                    busy = stopping,
                    onClick = {
                        Haptics.askDeny()
                        stopping = true
                        scope.launch {
                            val ok = onStopChat()
                            stopping = false
                            onDismiss()
                            if (ok) onStopped()
                        }
                    },
                )
                ActionButton(title = "Cancel", onClick = { confirming = false })
            }
        } else {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                onFind?.let { action ->
                    SheetMenuItem(
                        label = "Find in chat",
                        leadingIcon = { BrandMark(vector = PhoneIcons.Search, size = 18.dp) },
                        onClick = {
                            onDismiss()
                            action()
                        },
                    )
                }
                onRecent?.let { action ->
                    SheetMenuItem(
                        label = "Recent prompts",
                        leadingIcon = { BrandMark(vector = PhoneIcons.History, size = 18.dp) },
                        onClick = {
                            onDismiss()
                            action()
                        },
                    )
                }
                onAway?.let { action ->
                    SheetMenuItem(
                        label = "Snooze",
                        leadingIcon = { BrandMark(vector = PhoneIcons.Clock, size = 18.dp) },
                        onClick = {
                            onDismiss()
                            action()
                        },
                    )
                }
                SheetMenuItem(
                    label = "Copy link",
                    leadingIcon = { BrandMark(vector = PhoneIcons.Link, size = 18.dp) },
                    onClick = {
                        Haptics.copy()
                        onCopyLink()
                        onDismiss()
                    },
                )
                if (onStopChat != null) {
                    SheetMenuItem(
                        label = "Stop chat",
                        danger = true,
                        leadingIcon = { BrandMark(vector = PhoneIcons.Stop, size = 18.dp) },
                        onClick = { confirming = true },
                    )
                }
            }
        }
    }
}
