package com.nodelike.sikemux.home

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.WorkingSquares
import java.util.Locale

private val NAV_ROW_SHAPE = RoundedCornerShape(10.dp)
private val MORE_BUTTON_SHAPE = RoundedCornerShape(9.dp)

@Composable
internal fun SidebarSectionLabel(
    title: String,
    topPadding: Dp = 6.dp,
) {
    val palette = SikemuxTheme.palette
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        modifier = Modifier.fillMaxWidth().padding(start = 18.dp, end = 18.dp, top = topPadding, bottom = 4.dp),
    ) {
        Text(
            text = title,
            style = SikemuxTheme.typography.ui(11f, FontWeight.Medium).copy(letterSpacing = 1.76.sp),
            color = palette.tertiary,
        )
        Hairline(modifier = Modifier.weight(1f))
    }
}

@Composable
internal fun SidebarHostsHeader(onManageHosts: () -> Unit) {
    val palette = SikemuxTheme.palette
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        modifier = Modifier.fillMaxWidth().padding(start = 18.dp, end = 12.dp, top = 16.dp, bottom = 4.dp),
    ) {
        Text(
            text = "HOSTS",
            style = SikemuxTheme.typography.ui(11f, FontWeight.Medium).copy(letterSpacing = 1.76.sp),
            color = palette.tertiary,
        )
        Hairline(modifier = Modifier.weight(1f))
        Box(
            contentAlignment = Alignment.Center,
            modifier =
                Modifier
                    .size(30.dp)
                    .clip(MORE_BUTTON_SHAPE)
                    .clickable(role = Role.Button, onClick = onManageHosts)
                    .semantics { contentDescription = "Manage hosts" },
        ) {
            BrandMark(vector = PhoneIcons.More, size = 16.dp, tint = palette.tertiary)
        }
    }
}

@Composable
internal fun SidebarAllProjectsRow(
    selected: Boolean,
    count: Int,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    TreeLines(
        depth = 0,
        open = selected,
        modifier = Modifier.fillMaxWidth().padding(horizontal = 8.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            modifier =
                Modifier
                    .fillMaxWidth()
                    .height(44.dp)
                    .clip(NAV_ROW_SHAPE)
                    .background(if (selected) palette.active else Color.Transparent)
                    .clickable(role = Role.RadioButton, onClick = onClick)
                    .semantics { this.selected = selected }
                    .padding(horizontal = 10.dp),
        ) {
            BrandMark(
                vector = PhoneIcons.Stack,
                size = 17.dp,
                tint = if (selected) palette.ink else palette.secondary,
            )
            Text(
                text = "All projects",
                style = SikemuxTheme.typography.ui(14.5f, FontWeight.Medium).copy(letterSpacing = (-0.15).sp),
                color = palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            if (count > 0) {
                SidebarCount(count)
            }
        }
    }
}

@Composable
internal fun SidebarProjectRow(
    project: SidebarProject,
    selected: Boolean,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    TreeLines(
        depth = 0,
        open = selected,
        modifier = Modifier.fillMaxWidth().padding(horizontal = 8.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            modifier =
                Modifier
                    .fillMaxWidth()
                    .height(44.dp)
                    .clip(NAV_ROW_SHAPE)
                    .background(if (selected) palette.active else Color.Transparent)
                    .clickable(role = Role.RadioButton, onClick = onClick)
                    .semantics { this.selected = selected }
                    .padding(horizontal = 10.dp),
        ) {
            ProjectGlyph(shared = project.shared, size = 17.dp)
            Text(
                text = project.name,
                style = SikemuxTheme.typography.ui(14.5f, FontWeight.Medium).copy(letterSpacing = (-0.15).sp),
                color = palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            SidebarProjectTrailing(project)
        }
    }
}

@Composable
internal fun SidebarProjectTrailing(project: SidebarProject) {
    val palette = SikemuxTheme.palette
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        if (project.crew.isNotEmpty()) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(5.dp),
            ) {
                project.crew.forEach { provider ->
                    val vector = PhoneIcons.agentMark(provider.lowercase(Locale.US))
                    if (vector != null) {
                        val tint = if (PhoneIcons.isMulticolor(vector.name)) null else palette.secondary
                        BrandMark(vector = vector, size = 16.dp, tint = tint)
                    }
                }
            }
        }
        if (project.standing != ProjectSidebarStanding.Quiet || project.crew.isNotEmpty()) {
            Box(
                contentAlignment = Alignment.CenterEnd,
                modifier = Modifier.defaultMinSize(minWidth = 22.dp),
            ) {
                when (val standing = project.standing) {
                    is ProjectSidebarStanding.NeedsYou -> {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(2.dp),
                        ) {
                            if (standing.count > 1) {
                                Text(
                                    text = standing.count.toString(),
                                    style =
                                        SikemuxTheme.typography.ui(12.5f, FontWeight.Medium)
                                            .copy(fontFeatureSettings = "tnum"),
                                    color = palette.warn,
                                )
                            }
                            NeedsYouDot()
                        }
                    }
                    ProjectSidebarStanding.Working -> WorkingSquares()
                    ProjectSidebarStanding.Done -> {
                        Box(contentAlignment = Alignment.Center, modifier = Modifier.size(16.dp)) {
                            StatusDot(color = palette.accent, size = 7.dp)
                        }
                    }
                    ProjectSidebarStanding.Quiet -> Unit
                }
            }
        }
    }
}

@Composable
internal fun SidebarTreeChildren(
    activeTab: HomeTab,
    agentsCount: Int,
    asksCount: Int,
    artifactsCount: Int,
    onSelectTab: (HomeTab) -> Unit,
) {
    SidebarTreeChildRow(
        icon = PhoneIcons.Agents,
        label = HomeTab.Agents.label,
        active = activeTab == HomeTab.Agents,
        count = agentsCount,
        isAsks = false,
        isLast = false,
        onClick = { onSelectTab(HomeTab.Agents) },
    )
    SidebarTreeChildRow(
        icon = PhoneIcons.Bell,
        label = HomeTab.Asks.label,
        active = activeTab == HomeTab.Asks,
        count = asksCount,
        isAsks = true,
        isLast = false,
        onClick = { onSelectTab(HomeTab.Asks) },
    )
    SidebarTreeChildRow(
        icon = PhoneIcons.Presentation,
        label = HomeTab.Artifacts.label,
        active = activeTab == HomeTab.Artifacts,
        count = artifactsCount,
        isAsks = false,
        isLast = true,
        onClick = { onSelectTab(HomeTab.Artifacts) },
    )
}

@Composable
private fun SidebarTreeChildRow(
    icon: ImageVector,
    label: String,
    active: Boolean,
    count: Int,
    isAsks: Boolean,
    isLast: Boolean,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val tint = if (active) palette.accent else palette.secondary
    TreeLines(
        depth = 1,
        lines = listOf(if (isLast) TreeLineKind.Corner else TreeLineKind.Tick),
        modifier = Modifier.fillMaxWidth().padding(horizontal = 8.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            modifier =
                Modifier
                    .fillMaxWidth()
                    .height(44.dp)
                    .clip(NAV_ROW_SHAPE)
                    .clickable(role = Role.Tab, onClick = onClick)
                    .semantics { this.selected = active }
                    .padding(horizontal = 10.dp),
        ) {
            BrandMark(vector = icon, size = 16.dp, tint = tint)
            Text(
                text = label,
                style = SikemuxTheme.typography.ui(14f, FontWeight.Medium).copy(letterSpacing = (-0.1).sp),
                color = tint,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            if (isAsks && count > 0) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                    Text(
                        text = count.toString(),
                        style =
                            SikemuxTheme.typography.ui(12.5f, FontWeight.Medium)
                                .copy(fontFeatureSettings = "tnum"),
                        color = palette.warn,
                    )
                    NeedsYouDot()
                }
            } else if (count > 0) {
                SidebarCount(count)
            }
        }
    }
}

@Composable
internal fun SidebarHostRow(
    host: SidebarHost,
    singleHost: Boolean,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val highlighted = !singleHost && host.selected
    val dotColor =
        when (host.dotState) {
            SidebarHostDot.Online -> palette.live
            SidebarHostDot.Connecting -> palette.warn
            SidebarHostDot.Offline -> palette.rest
        }
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(horizontal = 8.dp)
                .height(44.dp)
                .clip(NAV_ROW_SHAPE)
                .background(if (highlighted) palette.active else Color.Transparent)
                .clickable(role = Role.Button, onClick = onClick)
                .semantics { this.selected = highlighted }
                .padding(horizontal = 10.dp),
    ) {
        DeviceKindIcon(kind = host.hostKind, size = 17.dp, tint = palette.host)
        Text(
            text = host.name,
            style = SikemuxTheme.typography.ui(14.5f, FontWeight.Medium).copy(letterSpacing = (-0.15).sp),
            color = palette.ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        Text(
            text = host.metaText,
            style = SikemuxTheme.typography.ui(13f).copy(fontFeatureSettings = "tnum"),
            color = palette.tertiary,
            maxLines = 1,
        )
        Box(contentAlignment = Alignment.Center, modifier = Modifier.size(16.dp)) {
            StatusDot(color = dotColor, size = 7.dp)
        }
    }
}

@Composable
private fun SidebarCount(count: Int) {
    Text(
        text = count.toString(),
        style = SikemuxTheme.typography.ui(13f).copy(fontFeatureSettings = "tnum"),
        color = SikemuxTheme.palette.tertiary,
    )
}
