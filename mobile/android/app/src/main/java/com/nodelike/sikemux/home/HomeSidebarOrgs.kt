package com.nodelike.sikemux.home

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.auth.OrgTile
import com.nodelike.sikemux.auth.ServerReach
import com.nodelike.sikemux.auth.ServerSummary
import com.nodelike.sikemux.auth.reach
import com.nodelike.sikemux.core.ServerOrg
import com.nodelike.sikemux.core.orgsByServer
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.StatusDot

/** The rail's projects of one org, or the person's own when [org] is null. */
@Immutable
data class SidebarOrg(
    val org: ServerOrg?,
    val projects: List<SidebarProject>,
    /** The company server it is on, when no other org is, so its logo stands for the org's. */
    val ownServer: ServerSummary?,
    val offline: Boolean,
)

/** Empty unless the projects span more than one org, as someone in one or none sees a plain list. */
internal fun buildSidebarOrgs(
    projects: List<SidebarProject>,
    hostEntries: List<UnifiedHostEntry>,
    servers: List<ServerSummary>,
): List<SidebarOrg> {
    val groups = projects.groupBy { it.org?.org?.id }
    if (groups.size < 2) return emptyList()
    val devices = hostEntries.map(UnifiedHostEntry::device)
    val orgs = orgsByServer(devices, hostEntries.associate { it.core to it.snapshot })
    val serverOf = devices.associate { it.core to it.owningServerId }
    val named = compareBy(String.CASE_INSENSITIVE_ORDER) { group: SidebarOrg -> group.org?.name.orEmpty() }
    return groups.values
        .map { owned ->
            val on = owned.flatMap { it.pathsByCore.keys }.mapNotNull(serverOf::get).distinct().singleOrNull()
            val company = servers.firstOrNull { it.id == on && !it.isCloud }
            SidebarOrg(
                org = owned.first().org?.org,
                projects = owned,
                ownServer = company?.takeIf { orgs[it.id]?.size == 1 },
                offline = company?.reach == ServerReach.Unreachable,
            )
        }.sortedWith(compareBy<SidebarOrg> { it.org != null }.then(named))
}

@Composable
internal fun SidebarOrgHeading(group: SidebarOrg) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val words = typography.ui(12.5f, FontWeight.Medium)
    Column(
        Modifier
            .fillMaxWidth()
            .padding(start = 18.dp, end = 18.dp, top = SikemuxSpace.s2)
            .semantics(mergeDescendants = true) { heading() },
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
            modifier = Modifier.fillMaxWidth().heightIn(min = 30.dp),
        ) {
            if (group.org != null) {
                OrgTile(group.org, group.ownServer, size = 16.dp)
            } else {
                Box(contentAlignment = Alignment.Center, modifier = Modifier.width(16.dp)) {
                    BrandMark(PhoneIcons.Home, size = 15.dp, tint = palette.tertiary)
                }
            }
            Text(
                group.org?.name ?: "Personal",
                style = words,
                color = palette.tertiary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            if (group.offline) {
                Text("offline", style = words, color = palette.tertiary)
                StatusDot(palette.inkFaint, size = 8.dp, hollow = true)
            }
        }
        if (group.offline) {
            Text(
                "Needs your VPN. Showing the last sync.",
                style = typography.ui(12.5f),
                color = palette.inkFaint,
                modifier = Modifier.padding(start = 26.dp, bottom = SikemuxSpace.s1),
            )
        }
    }
}
