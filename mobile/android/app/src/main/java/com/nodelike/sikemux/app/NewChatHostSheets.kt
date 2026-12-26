package com.nodelike.sikemux.app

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
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.auth.ServerSummary
import com.nodelike.sikemux.auth.hosts
import com.nodelike.sikemux.chat.composer.AttachSheet
import com.nodelike.sikemux.chat.composer.Attachment
import com.nodelike.sikemux.chat.composer.AttachmentKind
import com.nodelike.sikemux.chat.composer.NewChatKept
import com.nodelike.sikemux.chat.composer.NewChatState
import com.nodelike.sikemux.core.ChatContext
import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.HostKind
import com.nodelike.sikemux.core.HostSnapshot
import com.nodelike.sikemux.core.PairedDevice
import com.nodelike.sikemux.core.URIS
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.core.summarizeHostStatus
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SheetLabel
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import com.nodelike.sikemux.home.DeviceKindIcon
import com.nodelike.sikemux.home.resolveHostKind
import com.nodelike.sikemux.stash.StashItem
import com.nodelike.sikemux.stash.StashPicker
import com.nodelike.sikemux.stash.carriesFile
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import java.io.File
import java.util.UUID

@Immutable
internal data class NewChatHostOption(
    val core: String,
    val name: String,
    val hostKind: HostKind,
    val showOnline: Boolean,
    val connecting: Boolean,
    val detail: String,
)

internal fun buildNewChatHostOptions(
    devices: List<PairedDevice>,
    snapshots: Map<String, HostSnapshot>,
    servers: List<ServerSummary>,
    phoneOffline: Boolean = false,
): List<NewChatHostOption> {
    val accountByKey = servers.flatMap { it.hosts.hosts }.associateBy { it.key }
    return devices
        .filter { it.access == DeviceAccess.FULL }
        .map { device ->
            val snapshot = snapshots[device.core] ?: HostSnapshot(core = device.core)
            val status = summarizeHostStatus(snapshot, device, phoneOffline = phoneOffline)
            val showOnline = status.online || (status.stale && snapshot.quietReconnect)
            val connecting = !showOnline && status.connecting && status.problem == null
            val name = accountByKey[device.core]?.name?.takeIf { it.isNotBlank() } ?: device.displayName
            val hostKind =
                resolveHostKind(
                    viewKind = snapshot.view?.hostKind,
                    infoKind = snapshot.hostInfo?.kind,
                    savedKind = device.hostKind,
                )
            val detail = if (showOnline) status.facts.ifBlank { "Online" } else status.line
            NewChatHostOption(device.core, name, hostKind, showOnline, connecting, detail)
        }
}

@Composable
internal fun NewChatHostSheets(
    container: AppContainer,
    state: NewChatState,
    hosts: List<NewChatHostOption>,
    selectedCore: String,
    hostSheetOpen: Boolean,
    attachOpen: Boolean,
    stashOpen: Boolean,
    onPickHost: (String) -> Unit,
    onCloseHost: () -> Unit,
    onCloseAttach: () -> Unit,
    onOpenStash: () -> Unit,
    onCloseStash: () -> Unit,
    onApplyStash: (StashItem) -> Unit,
    onStashPrompt: (NewChatKept) -> Unit,
) {
    if (hostSheetOpen) {
        NewChatHostPickerSheet(
            hosts = hosts,
            selectedCore = selectedCore,
            onPick = onPickHost,
            onDismiss = onCloseHost,
        )
    }
    AttachSheet(
        shown = attachOpen,
        room = state.room,
        onDismissRequest = onCloseAttach,
        onAttach = { picked ->
            onCloseAttach()
            state.attach(picked)
        },
        onProblem = { state.problem = it },
        onPickFromStash = onOpenStash,
        onStashPrompt =
            if (state.stashable) {
                {
                    onCloseAttach()
                    onStashPrompt(state.takeForStash())
                }
            } else {
                null
            },
    )
    if (stashOpen) {
        StashPicker(
            store = container.stashStore,
            chosen = emptyList(),
            onToggle = { item ->
                onCloseStash()
                onApplyStash(item)
            },
            onAddNew = { items ->
                onCloseStash()
                items.forEach(onApplyStash)
            },
            onClose = onCloseStash,
            onStashPrompt =
                if (state.stashable) {
                    {
                        onCloseStash()
                        onStashPrompt(state.takeForStash())
                    }
                } else {
                    null
                },
        )
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun NewChatHostPickerSheet(
    hosts: List<NewChatHostOption>,
    selectedCore: String,
    onPick: (core: String) -> Unit,
    onDismiss: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current
    val groupShape = RoundedCornerShape(SikemuxRadius.card)

    SikemuxSheet(
        onDismissRequest = onDismiss,
        header = { SheetLabel("Host") },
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
                hosts.forEachIndexed { index, host ->
                    val selected = host.core == selectedCore
                    val active = host.showOnline || host.connecting
                    if (index > 0) Hairline()
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
                        verticalAlignment = Alignment.CenterVertically,
                        modifier =
                            Modifier
                                .fillMaxWidth()
                                .defaultMinSize(minHeight = 56.dp)
                                .background(if (selected) palette.active else Color.Transparent)
                                .alpha(if (active || selected) 1f else 0.65f)
                                .clickable(
                                    role = Role.Button,
                                    onClick = {
                                        haptics.hostPill()
                                        onPick(host.core)
                                    },
                                )
                                .padding(horizontal = SikemuxSpace.s3h, vertical = SikemuxSpace.s2),
                    ) {
                        Box(contentAlignment = Alignment.Center, modifier = Modifier.size(30.dp)) {
                            DeviceKindIcon(
                                kind = host.hostKind,
                                size = 21.dp,
                                tint = if (active) palette.host else palette.tertiary,
                            )
                            Box(
                                modifier =
                                    Modifier
                                        .align(Alignment.BottomEnd)
                                        .size(9.dp)
                                        .clip(CircleShape)
                                        .background(
                                            when {
                                                host.showOnline -> palette.live
                                                host.connecting -> palette.warn
                                                else -> palette.danger
                                            },
                                        )
                                        .border(2.dp, palette.raised, CircleShape),
                            )
                        }
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = host.name,
                                style = typography.row,
                                color = if (active || selected) palette.ink else palette.tertiary,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Text(
                                text = host.detail,
                                style = typography.meta,
                                color = palette.tertiary,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                        if (selected) {
                            BrandMark(vector = PhoneIcons.Check, size = 17.dp, tint = palette.accent)
                        }
                    }
                }
            }
            Spacer(modifier = Modifier.height(SikemuxSpace.s1))
        }
    }
}

internal fun applyStashItem(
    scope: CoroutineScope,
    container: AppContainer,
    state: NewChatState,
    item: StashItem,
) {
    if (!item.kind.carriesFile) {
        val label = item.preview?.title ?: item.text?.take(48) ?: item.url ?: "Stashed item"
        state.draft.addChips(listOf(ChatContext(URIS.STASH_URI + item.id, label, item.text.orEmpty())))
        return
    }
    scope.launch {
        runCatching {
            val folder = container.stashStore.downloadFolder(item.id)
            val name = item.name ?: "file"
            val dest = File(folder, name)
            container.stashApi.download(item.id, dest)
            val mime = item.mime ?: "application/octet-stream"
            val kind = if (mime.startsWith("image/")) AttachmentKind.Image else AttachmentKind.File
            val attached =
                Attachment(UUID.randomUUID().toString(), kind, name, mime, dest.absolutePath, dest.length())
            state.attach(listOf(attached))
        }.onFailure { state.problem = problemOf(it) }
    }
}
