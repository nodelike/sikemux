package com.nodelike.sikemux.home

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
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
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.HostJoins
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.PairedDevice
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.ButtonKind
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.launch

@Composable
internal fun HostManageBody(
    entry: UnifiedHostEntry,
    hub: Hub,
    hostJoins: HostJoins?,
    onBack: () -> Unit,
    onOpenPairing: () -> Unit,
    onDismiss: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current
    val scope = rememberCoroutineScope()
    var forgetting by remember { mutableStateOf(false) }
    var problem by remember { mutableStateOf<String?>(null) }

    val detail =
        listOfNotNull(
            formatHostVersion(entry.device),
            if (entry.device.access == DeviceAccess.WATCH) "Watch only" else null,
            entry.status.line,
        ).joinToString(" · ")

    Column(verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3), modifier = Modifier.fillMaxWidth()) {
        SheetSubHeader(title = entry.name, onBack = onBack)
        Column(
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
            modifier = Modifier.fillMaxWidth().padding(vertical = SikemuxSpace.s2),
        ) {
            val iconShape = RoundedCornerShape(SikemuxRadius.card)
            Box(
                contentAlignment = Alignment.Center,
                modifier =
                    Modifier
                        .size(48.dp)
                        .clip(iconShape)
                        .background(palette.raised)
                        .border(1.dp, palette.border, iconShape),
            ) {
                DeviceKindIcon(kind = entry.device.kind, size = 24.dp, tint = palette.ink)
            }
            Text(
                text = detail,
                style = typography.meta,
                color = palette.tertiary,
                textAlign = TextAlign.Center,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        }
        if (entry.device.access == DeviceAccess.FULL) {
            ActionButton(
                title = "Paired devices",
                onClick = {
                    haptics.tabSwitch()
                    onOpenPairing()
                },
            )
        }
        if (problem != null) {
            Text(text = problem.orEmpty(), style = typography.meta, color = palette.danger)
        }
        ActionButton(
            title = if (forgetting) "Forgetting…" else "Forget this host",
            kind = ButtonKind.Danger,
            busy = forgetting,
            leadingIcon = { BrandMark(vector = PhoneIcons.Trash, size = 17.dp, tint = palette.danger) },
            onClick = {
                if (forgetting) return@ActionButton
                haptics.askDeny()
                forgetting = true
                problem = null
                scope.launch {
                    try {
                        hub.forget(entry.core)
                        hostJoins?.forgotHost(entry.core)
                        onDismiss()
                    } catch (error: Throwable) {
                        haptics.errorReject()
                        problem = problemOf(error)
                        forgetting = false
                    }
                }
            },
        )
    }
}

@Composable
internal fun SheetSubHeader(
    title: String,
    onBack: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.fillMaxWidth()) {
        IconActionButton(onClick = onBack, contentDescription = "Back", tint = palette.secondary) {
            BrandMark(
                vector = PhoneIcons.Chevron,
                size = 18.dp,
                tint = palette.secondary,
                modifier = Modifier.rotate(180f),
            )
        }
        Text(
            text = title,
            style = typography.heading,
            color = palette.ink,
            textAlign = TextAlign.Center,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        Spacer(modifier = Modifier.size(44.dp))
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun NewChatHostSheet(
    hosts: List<UnifiedHostEntry>,
    onPick: (core: String) -> Unit,
    onDismiss: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current
    val groupShape = RoundedCornerShape(SikemuxRadius.card)

    SikemuxSheet(
        onDismissRequest = onDismiss,
        header = {
            Text(
                text = "New chat on",
                style = typography.heading,
                color = palette.ink,
                modifier = Modifier.padding(horizontal = SikemuxSpace.s1).padding(bottom = SikemuxSpace.s3),
            )
        },
    ) {
        Column(
            verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
            modifier = Modifier.fillMaxWidth().verticalScroll(rememberScrollState()),
        ) {
            Column(
                modifier =
                    Modifier
                        .fillMaxWidth()
                        .clip(groupShape)
                        .background(palette.raised)
                        .border(1.dp, palette.border, groupShape),
            ) {
                hosts.forEachIndexed { index, entry ->
                    if (index > 0) Hairline()
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
                        verticalAlignment = Alignment.CenterVertically,
                        modifier =
                            Modifier
                                .fillMaxWidth()
                                .defaultMinSize(minHeight = 54.dp)
                                .alpha(if (entry.showOnline) 1f else 0.45f)
                                .clickable(
                                    enabled = entry.showOnline,
                                    role = Role.Button,
                                    onClick = {
                                        haptics.hostPill()
                                        onDismiss()
                                        onPick(entry.core)
                                    },
                                )
                                .padding(horizontal = SikemuxSpace.s3h, vertical = SikemuxSpace.s2),
                    ) {
                        StatusDot(
                            color = if (entry.showOnline) palette.live else palette.danger,
                            size = 8.dp,
                        )
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = entry.name,
                                style = typography.row,
                                color = palette.ink,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            val statusText =
                                if (entry.showOnline) entry.status.facts.ifBlank { "Online" } else entry.status.line
                            Text(
                                text = statusText,
                                style = typography.meta,
                                color = palette.tertiary,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                        if (entry.showOnline) {
                            BrandMark(vector = PhoneIcons.Chevron, size = 14.dp, tint = palette.rest)
                        }
                    }
                }
            }
            Spacer(modifier = Modifier.height(SikemuxSpace.s1))
        }
    }
}

internal fun formatHostVersion(device: PairedDevice): String? =
    listOfNotNull(
        device.channelLabel,
        device.version?.takeIf { it.isNotBlank() }?.let { "v$it" },
    ).takeIf { it.isNotEmpty() }?.joinToString(" · ")
