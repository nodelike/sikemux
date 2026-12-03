package com.nodelike.sikemux.home

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme

private val NAV_ROW_SHAPE = RoundedCornerShape(10.dp)
private val ASKS_BADGE_SHAPE = RoundedCornerShape(10.dp)
private const val MAX_BADGE_COUNT = 99

@Composable
internal fun SidebarHeader() {
    val palette = SikemuxTheme.palette
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        modifier =
            Modifier
                .fillMaxWidth()
                .height(54.dp)
                .padding(start = 18.dp, end = 18.dp, top = 2.dp, bottom = 6.dp),
    ) {
        BrandMark(vector = PhoneIcons.Brand, size = 22.dp, tint = palette.accent)
        Text(
            text = "Sikemux",
            style = SikemuxTheme.typography.ui(17f, FontWeight.SemiBold).copy(letterSpacing = (-0.3).sp),
            color = palette.ink,
        )
    }
}

@Composable
internal fun SidebarNavSection(
    activeTab: HomeTab,
    agentsCount: Int,
    asksCount: Int,
    artifactsCount: Int,
    onSelectTab: (HomeTab) -> Unit,
) {
    Column(modifier = Modifier.fillMaxWidth()) {
        SidebarNavRow(
            icon = PhoneIcons.Agents,
            label = HomeTab.Agents.label,
            selected = activeTab == HomeTab.Agents,
            trailing = { if (agentsCount > 0) SidebarCount(agentsCount) },
            onClick = { onSelectTab(HomeTab.Agents) },
        )
        SidebarNavRow(
            icon = PhoneIcons.Bell,
            label = HomeTab.Asks.label,
            selected = activeTab == HomeTab.Asks,
            trailing = { if (asksCount > 0) SidebarAsksBadge(asksCount) },
            onClick = { onSelectTab(HomeTab.Asks) },
        )
        SidebarNavRow(
            icon = PhoneIcons.Presentation,
            label = HomeTab.Artifacts.label,
            selected = activeTab == HomeTab.Artifacts,
            trailing = { if (artifactsCount > 0) SidebarCount(artifactsCount) },
            onClick = { onSelectTab(HomeTab.Artifacts) },
        )
    }
}

@Composable
private fun SidebarNavRow(
    icon: ImageVector,
    label: String,
    selected: Boolean,
    trailing: @Composable () -> Unit,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(horizontal = 8.dp)
                .height(44.dp)
                .clip(NAV_ROW_SHAPE)
                .background(if (selected) palette.active else Color.Transparent)
                .clickable(role = Role.Tab, onClick = onClick)
                .semantics { this.selected = selected }
                .padding(horizontal = 10.dp),
    ) {
        BrandMark(vector = icon, size = 19.dp, tint = if (selected) palette.ink else palette.tertiary)
        Text(
            text = label,
            style = SikemuxTheme.typography.ui(15f, FontWeight.Medium).copy(letterSpacing = (-0.15).sp),
            color = if (selected) palette.ink else palette.secondary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        trailing()
    }
}

@Composable
internal fun SidebarProjectsLabel() {
    val palette = SikemuxTheme.palette
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        modifier = Modifier.fillMaxWidth().padding(start = 18.dp, end = 18.dp, top = 20.dp, bottom = 8.dp),
    ) {
        Text(
            text = "PROJECTS",
            style = SikemuxTheme.typography.ui(11f, FontWeight.Medium).copy(letterSpacing = 1.76.sp),
            color = palette.tertiary,
        )
        Hairline(modifier = Modifier.weight(1f))
    }
}

@Composable
internal fun SidebarAllProjectsRow(
    selected: Boolean,
    count: Int,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(horizontal = 8.dp)
                .height(40.dp)
                .clip(NAV_ROW_SHAPE)
                .clickable(role = Role.RadioButton, onClick = onClick)
                .semantics { this.selected = selected }
                .padding(horizontal = 10.dp),
    ) {
        BrandMark(
            vector = PhoneIcons.Stack,
            size = 17.dp,
            tint = if (selected) palette.ink else palette.tertiary,
        )
        Text(
            text = "All projects",
            style = SikemuxTheme.typography.ui(14.5f, FontWeight.Medium).copy(letterSpacing = (-0.15).sp),
            color = if (selected) palette.ink else palette.secondary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        if (selected) {
            BrandMark(vector = PhoneIcons.Check, size = 16.dp, tint = palette.ink)
        } else if (count > 0) {
            SidebarCount(count)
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
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(horizontal = 8.dp)
                .height(40.dp)
                .clip(NAV_ROW_SHAPE)
                .clickable(role = Role.RadioButton, onClick = onClick)
                .semantics { this.selected = selected }
                .padding(horizontal = 10.dp),
    ) {
        ProjectGlyph(shared = project.shared, size = 17.dp)
        Text(
            text = project.name,
            style = SikemuxTheme.typography.ui(14.5f, FontWeight.Medium).copy(letterSpacing = (-0.15).sp),
            color = if (selected) palette.ink else palette.secondary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        if (selected) {
            BrandMark(vector = PhoneIcons.Check, size = 16.dp, tint = palette.ink)
        } else if (project.agentCount > 0) {
            SidebarCount(project.agentCount)
        }
    }
}

@Composable
internal fun SidebarFooter(
    hostsSummary: String,
    onOpenHosts: () -> Unit,
    onOpenSettings: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    Column(modifier = Modifier.fillMaxWidth().navigationBarsPadding()) {
        Hairline()
        Spacer(Modifier.height(8.dp))
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            modifier =
                Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 8.dp)
                    .height(44.dp)
                    .clip(NAV_ROW_SHAPE)
                    .clickable(role = Role.Button, onClick = onOpenHosts)
                    .padding(horizontal = 10.dp),
        ) {
            BrandMark(vector = PhoneIcons.Laptop, size = 19.dp, tint = palette.tertiary)
            Text(
                text = "Hosts",
                style = SikemuxTheme.typography.ui(15f, FontWeight.Medium).copy(letterSpacing = (-0.15).sp),
                color = palette.secondary,
                modifier = Modifier.weight(1f),
            )
            if (hostsSummary.isNotEmpty()) {
                Text(
                    text = hostsSummary,
                    style = SikemuxTheme.typography.ui(12.5f, FontWeight.Medium).copy(fontFeatureSettings = "tnum"),
                    color = palette.tertiary,
                )
            }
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
                    .clickable(role = Role.Button, onClick = onOpenSettings)
                    .padding(horizontal = 10.dp),
        ) {
            SettingsOrb(size = 20.dp)
            Text(
                text = "Settings",
                style = SikemuxTheme.typography.ui(15f, FontWeight.Medium).copy(letterSpacing = (-0.15).sp),
                color = palette.secondary,
                modifier = Modifier.weight(1f),
            )
        }
        Spacer(Modifier.height(4.dp))
    }
}

@Composable
private fun SidebarCount(count: Int) {
    Text(
        text = count.toString(),
        style = SikemuxTheme.typography.ui(12.5f, FontWeight.Medium).copy(fontFeatureSettings = "tnum"),
        color = SikemuxTheme.palette.tertiary,
    )
}

@Composable
private fun SidebarAsksBadge(count: Int) {
    val palette = SikemuxTheme.palette
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            Modifier
                .defaultMinSize(minWidth = 20.dp, minHeight = 20.dp)
                .clip(ASKS_BADGE_SHAPE)
                .background(palette.warn)
                .padding(horizontal = 6.dp),
    ) {
        Text(
            text = if (count > MAX_BADGE_COUNT) "99+" else count.toString(),
            style = SikemuxTheme.typography.ui(12f, FontWeight.SemiBold).copy(fontFeatureSettings = "tnum"),
            color = palette.ground,
        )
    }
}
