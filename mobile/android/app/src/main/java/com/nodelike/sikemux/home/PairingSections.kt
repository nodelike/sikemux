package com.nodelike.sikemux.home

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.ApprovalSetting
import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.DeviceInfo
import com.nodelike.sikemux.core.HostCalls
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.LinkedHost
import com.nodelike.sikemux.core.PendingDevice
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.RemotePairing
import com.nodelike.sikemux.core.formatAgeShort
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.ListRow
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SectionLabel
import com.nodelike.sikemux.design.SikemuxChip
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.SwitchListRow
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.launch

@Composable
internal fun ApprovalSettingRow(
    core: String,
    hub: Hub,
    isOpen: Boolean,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current
    val scope = rememberCoroutineScope()
    var enabled by remember(core) { mutableStateOf<Boolean?>(null) }
    var problem by remember(core) { mutableStateOf<String?>(null) }

    LaunchedEffect(core, isOpen) {
        val conn = hub.live(core).connection ?: return@LaunchedEffect
        try {
            enabled = HostCalls.invoke(conn, PhoneCall.RequireApproval).requireApproval
            problem = null
        } catch (error: Throwable) {
            problem = problemOf(error)
        }
    }

    SwitchListRow(
        title = "Require approval for new devices",
        checked = enabled == true,
        enabled = enabled != null,
        icon = { BrandMark(vector = PhoneIcons.Lock, size = 18.dp, tint = palette.secondary) },
        detail = {
            Text(
                text = problem ?: "Ask here before a device or host on your account connects",
                style = typography.meta,
                color = if (problem != null) palette.danger else palette.tertiary,
            )
        },
        onCheckedChange = { next ->
            val conn = hub.live(core).connection ?: return@SwitchListRow
            haptics.tabSwitch()
            enabled = next
            scope.launch {
                try {
                    HostCalls.invoke(conn, PhoneCall.SetRequireApproval, ApprovalSetting(requireApproval = next))
                    problem = null
                } catch (error: Throwable) {
                    enabled = !next
                    haptics.errorReject()
                    problem = problemOf(error)
                }
            }
        },
    )
}

@Composable
internal fun PairingSections(
    data: RemotePairing,
    phoneId: String?,
    busyId: String?,
    nowMs: Long,
    onAnswer: (String, DeviceAccess?) -> Unit,
    onEditDevice: (DeviceInfo) -> Unit,
) {
    val pending = data.pending.filter { it.expiresAt > nowMs }
    val pendingLinks = data.pendingLinks.filter { it.expiresAt > nowMs }
    if (pending.isNotEmpty()) PendingConnectSection(pending, busyId, onAnswer)
    PairedDevicesSection(data.devices, phoneId, nowMs, onEditDevice)
    if (pendingLinks.isNotEmpty()) PendingLinksSection(pendingLinks, busyId, onAnswer)
    if (data.links.isNotEmpty()) LinkedHostsSection(data.links, nowMs)
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun PendingConnectSection(
    pending: List<PendingDevice>,
    busyId: String?,
    onAnswer: (String, DeviceAccess?) -> Unit,
) {
    val palette = SikemuxTheme.palette
    SectionLabel(text = "Asking to connect")
    pending.forEach { request ->
        ListRow(
            title = request.name.ifBlank { "A phone" },
            detail = "${platformDisplayName(request.platform)} · from your account",
            mark = { BrandMark(vector = PhoneIcons.Phone, size = 18.dp, tint = palette.ink) },
        )
        FlowRow(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
            verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
            modifier = Modifier.padding(start = 38.dp, top = 2.dp, bottom = SikemuxSpace.s2),
        ) {
            SikemuxChip(title = "Refuse", busy = busyId == request.id, onClick = { onAnswer(request.id, null) })
            SikemuxChip(
                title = "Watch only",
                busy = busyId == request.id,
                onClick = { onAnswer(request.id, DeviceAccess.WATCH) },
            )
            SikemuxChip(
                title = "Full control",
                primary = true,
                busy = busyId == request.id,
                onClick = { onAnswer(request.id, DeviceAccess.FULL) },
            )
        }
    }
}

@Composable
private fun PairedDevicesSection(
    devices: List<DeviceInfo>,
    phoneId: String?,
    nowMs: Long,
    onEditDevice: (DeviceInfo) -> Unit,
) {
    val palette = SikemuxTheme.palette
    SectionLabel(text = "Paired")
    devices.forEach { paired ->
        val isSelf = paired.id == phoneId
        val seen = paired.lastSeen?.let { "seen ${formatAgeShort(it, nowMs)}" } ?: "never connected"
        val chevron: (@Composable () -> Unit)? =
            if (isSelf) null else ({ BrandMark(vector = PhoneIcons.Chevron, size = 14.dp, tint = palette.rest) })
        ListRow(
            title = paired.name.ifBlank { "Unnamed phone" },
            detail = "${accessLabel(paired.access)} · ${if (isSelf) "this phone" else seen}",
            mark = { BrandMark(vector = PhoneIcons.Phone, size = 18.dp, tint = palette.secondary) },
            end = chevron,
            onClick = if (isSelf) null else ({ onEditDevice(paired) }),
        )
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun PendingLinksSection(
    pendingLinks: List<PendingDevice>,
    busyId: String?,
    onAnswer: (String, DeviceAccess?) -> Unit,
) {
    val palette = SikemuxTheme.palette
    SectionLabel(text = "Asking to link")
    pendingLinks.forEach { request ->
        val icon = if (request.platform == "linux") PhoneIcons.DrawnDesktop else PhoneIcons.Laptop
        ListRow(
            title = request.name.ifBlank { "A host" },
            detail = "${platformDisplayName(request.platform)} · from your account",
            mark = { BrandMark(vector = icon, size = 18.dp, tint = palette.ink) },
        )
        FlowRow(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
            verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
            modifier = Modifier.padding(start = 38.dp, top = 2.dp, bottom = SikemuxSpace.s2),
        ) {
            SikemuxChip(title = "Decline", busy = busyId == request.id, onClick = { onAnswer(request.id, null) })
            SikemuxChip(
                title = "Allow",
                primary = true,
                busy = busyId == request.id,
                onClick = { onAnswer(request.id, DeviceAccess.FULL) },
            )
        }
    }
}

@Composable
private fun LinkedHostsSection(
    links: List<LinkedHost>,
    nowMs: Long,
) {
    val palette = SikemuxTheme.palette
    SectionLabel(text = "Linked hosts")
    links.forEach { link ->
        val reach =
            when {
                link.connected -> "connected"
                link.lastSeen != null -> "seen ${formatAgeShort(link.lastSeen, nowMs)}"
                else -> "never connected"
            }
        val agentsPart =
            when (link.agents) {
                1L -> "1 agent"
                in 2L..Long.MAX_VALUE -> "${link.agents} agents"
                else -> null
            }
        val detail = listOfNotNull(platformDisplayName(link.platform), reach, agentsPart).joinToString(" · ")
        val icon = if (link.platform == "linux") PhoneIcons.DrawnDesktop else PhoneIcons.Laptop
        ListRow(
            title = link.name,
            detail = detail,
            mark = { BrandMark(vector = icon, size = 18.dp, tint = palette.secondary) },
        )
    }
}

private fun accessLabel(access: DeviceAccess): String =
    when (access) {
        DeviceAccess.FULL -> "Full control"
        DeviceAccess.WATCH -> "Watch only"
        DeviceAccess.UNKNOWN -> access.wire
    }

private fun platformDisplayName(platform: String): String =
    when (platform) {
        "ios" -> "iOS"
        "android" -> "Android"
        "macos" -> "macOS"
        "linux" -> "Linux"
        "web" -> "Web"
        else -> platform
    }
