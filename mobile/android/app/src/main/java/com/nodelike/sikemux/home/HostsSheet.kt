package com.nodelike.sikemux.home

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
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
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.auth.ServerSummary
import com.nodelike.sikemux.auth.hosts
import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.HostJoins
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.ServerId
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

private sealed interface HostsSheetMode {
    data object ListMode : HostsSheetMode

    data object PairMode : HostsSheetMode

    data class ManageHost(val core: String) : HostsSheetMode
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun HostsSheet(
    hosts: List<UnifiedHostEntry>,
    accountState: AccountHostsState,
    selectedCore: String?,
    initialManageCore: String?,
    hub: Hub,
    hostJoins: HostJoins?,
    onSelect: (core: String?) -> Unit,
    onOpenPairing: (core: String) -> Unit,
    onOpenHostSignIn: (code: String?, serverOrigin: String?) -> Unit,
    onDismiss: () -> Unit,
) {
    var mode by remember(initialManageCore) {
        mutableStateOf<HostsSheetMode>(
            if (initialManageCore != null) HostsSheetMode.ManageHost(initialManageCore) else HostsSheetMode.ListMode,
        )
    }
    val unpaired =
        remember(accountState.hosts, hosts) {
            val pairedKeys = hosts.mapTo(HashSet()) { it.core }
            accountState.hosts.filter { it.key !in pairedKeys }
        }

    SikemuxSheet(onDismissRequest = onDismiss) {
        when (val current = mode) {
            is HostsSheetMode.ManageHost -> {
                val entry = hosts.firstOrNull { it.core == current.core }
                if (entry != null) {
                    HostManageBody(
                        entry = entry,
                        hub = hub,
                        hostJoins = hostJoins,
                        onBack = { mode = HostsSheetMode.ListMode },
                        onOpenPairing = {
                            onDismiss()
                            onOpenPairing(entry.core)
                        },
                        onDismiss = onDismiss,
                    )
                } else {
                    mode = HostsSheetMode.ListMode
                }
            }
            HostsSheetMode.PairMode -> {
                Column(
                    verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    SheetSubHeader(title = "Pair a host", onBack = { mode = HostsSheetMode.ListMode })
                    HostSlot()
                    BringItIn(
                        accountLabel = accountState.accountLabel,
                        onCode = {
                            onDismiss()
                            onOpenHostSignIn(null, null)
                        },
                    )
                }
            }
            HostsSheetMode.ListMode -> {
                HostsListBody(
                    hosts = hosts,
                    unpaired = unpaired,
                    accountKeys = accountState.hosts.mapTo(HashSet()) { it.key },
                    servers = accountState.servers,
                    selectedCore = selectedCore,
                    hostJoins = hostJoins,
                    onSelectHost = { core ->
                        if (hosts.size + unpaired.size > 1) {
                            onSelect(core)
                            onDismiss()
                        } else {
                            mode = HostsSheetMode.ManageHost(core)
                        }
                    },
                    onManageHost = { core -> mode = HostsSheetMode.ManageHost(core) },
                    onStartPair = { mode = HostsSheetMode.PairMode },
                )
            }
        }
    }
}

/** Whether a server has said which hosts it knows, since until then a host it leaves out means nothing. */
private fun List<ServerSummary>.haveListed(owner: ServerId): Boolean =
    any { it.id == owner && it.hosts.loaded && it.hosts.problem == null }

@Composable
private fun HostsListBody(
    hosts: List<UnifiedHostEntry>,
    unpaired: List<AccountHostInfo>,
    accountKeys: Set<String>,
    servers: List<ServerSummary>,
    selectedCore: String?,
    hostJoins: HostJoins?,
    onSelectHost: (String) -> Unit,
    onManageHost: (String) -> Unit,
    onStartPair: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current

    Column(
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.padding(horizontal = SikemuxSpace.s1),
        ) {
            Text(text = "Hosts", style = typography.heading, color = palette.ink)
            Text(
                text = hosts.size.toString(),
                style = typography.meta.copy(fontFeatureSettings = "tnum"),
                color = palette.tertiary,
            )
        }
        Column(
            verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
            modifier = Modifier.fillMaxWidth().weight(1f, fill = false).verticalScroll(rememberScrollState()),
        ) {
            if (hosts.isNotEmpty()) {
                val groupShape = RoundedCornerShape(SikemuxRadius.card)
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
                        HostSheetRow(
                            entry = entry,
                            offAccount = entry.core !in accountKeys && servers.haveListed(entry.device.owningServerId),
                            selected = hosts.size + unpaired.size > 1 && selectedCore == entry.core,
                            onSelect = {
                                haptics.hostPill()
                                onSelectHost(entry.core)
                            },
                            onManage = {
                                haptics.tabSwitch()
                                onManageHost(entry.core)
                            },
                        )
                    }
                }
            }
            unpaired.forEach { host -> AccountHostCard(host = host, hostJoins = hostJoins) }
        }
        val pairShape = RoundedCornerShape(SikemuxRadius.card)
        Row(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
            verticalAlignment = Alignment.CenterVertically,
            modifier =
                Modifier
                    .fillMaxWidth()
                    .defaultMinSize(minHeight = 50.dp)
                    .clip(pairShape)
                    .background(palette.raised)
                    .border(1.dp, palette.border, pairShape)
                    .clickable(
                        role = Role.Button,
                        onClick = {
                            haptics.tabSwitch()
                            onStartPair()
                        },
                    )
                    .padding(horizontal = SikemuxSpace.s3h),
        ) {
            BrandMark(vector = PhoneIcons.Plus, size = 17.dp, tint = palette.accent)
            Text(text = "Pair a host", style = typography.row, color = palette.accent)
        }
    }
}

@Composable
private fun HostSheetRow(
    entry: UnifiedHostEntry,
    offAccount: Boolean,
    selected: Boolean,
    onSelect: () -> Unit,
    onManage: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val counts = remember(entry.view) { hostActivityCounts(entry.view) }
    val meta = remember(entry, offAccount) { buildHostSheetMeta(entry, offAccount) }

    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .background(if (selected) palette.active else Color.Transparent)
                .padding(start = SikemuxSpace.s3h, end = SikemuxSpace.s1),
    ) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
            verticalAlignment = Alignment.CenterVertically,
            modifier =
                Modifier
                    .weight(1f)
                    .defaultMinSize(minHeight = 58.dp)
                    .clickable(role = Role.Button, onClick = onSelect)
                    .padding(vertical = SikemuxSpace.s2)
                    .semantics { this.selected = selected },
        ) {
            HostSheetAvatar(entry = entry)
            HostSheetInfo(
                entry = entry,
                meta = meta,
                counts = counts,
                selected = selected,
                modifier = Modifier.weight(1f),
            )
        }
        IconActionButton(onClick = onManage, contentDescription = "Host options") {
            BrandMark(vector = PhoneIcons.More, size = 18.dp, tint = palette.tertiary)
        }
    }
}

private fun buildHostSheetMeta(
    entry: UnifiedHostEntry,
    offAccount: Boolean,
): String {
    val view = entry.view
    val stateText =
        when {
            offAccount -> "Not on your account"
            entry.showOnline && view != null -> summarizeHostView(view)
            entry.showOnline -> "Online"
            else -> entry.status.line
        }
    val accessNote = if (entry.device.access == DeviceAccess.WATCH) "Watch only" else null
    return listOfNotNull(formatHostVersion(entry.device), accessNote, stateText).joinToString(" · ")
}

@Composable
private fun HostSheetAvatar(entry: UnifiedHostEntry) {
    val palette = SikemuxTheme.palette
    val active = entry.showOnline || entry.connecting
    Box(contentAlignment = Alignment.Center, modifier = Modifier.size(32.dp)) {
        DeviceKindIcon(
            kind = entry.hostKind,
            size = 22.dp,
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
                            entry.showOnline -> palette.live
                            entry.connecting -> palette.warn
                            else -> palette.danger
                        },
                    )
                    .border(2.dp, palette.raised, CircleShape),
        )
    }
}

@Composable
private fun HostSheetInfo(
    entry: UnifiedHostEntry,
    meta: String,
    counts: HostActivityCounts,
    selected: Boolean,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val dim = !entry.showOnline && !entry.connecting
    Column(modifier = modifier) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = entry.name,
                style = typography.row,
                color = if (dim) palette.tertiary else palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (selected) BrandMark(vector = PhoneIcons.Check, size = 14.dp, tint = palette.accent)
        }
        Text(
            text =
                buildAnnotatedString {
                    append(meta)
                    if (counts.working > 0) {
                        withStyle(SpanStyle(color = palette.live)) { append(" · ${counts.working} working") }
                    }
                    if (counts.asks > 0) {
                        val unit = if (counts.asks == 1) "ask" else "asks"
                        withStyle(SpanStyle(color = palette.warn)) { append(" · ${counts.asks} $unit") }
                    }
                },
            style = typography.meta,
            color = palette.tertiary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}
