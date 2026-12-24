package com.nodelike.sikemux.home

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

private val ALL_HOSTS_CHIP_SHAPE = RoundedCornerShape(6.dp)
private val HOSTS_MORE_BUTTON_SHAPE = RoundedCornerShape(9.dp)

@Composable
internal fun HomeSidebarNormalBody(
    activeTab: HomeTab,
    data: HomeSidebarData,
    actions: HomeSidebarActions,
    modifier: Modifier = Modifier,
) {
    val haptics = LocalHaptics.current
    Column(
        modifier =
            modifier
                .fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .padding(bottom = SikemuxSpace.s4),
    ) {
        SidebarSectionLabel("PROJECTS")

        val allSelected = data.selectedProjectKey == null
        SidebarAllProjectsRow(
            selected = allSelected,
            count = data.allAgentsCount,
            onClick = {
                haptics.tabSwitch()
                if (allSelected) actions.onOpenChange(false) else actions.onSelectProject(null)
            },
        )
        if (allSelected) {
            SidebarTreeChildren(
                activeTab = activeTab,
                agentsCount = data.allAgentsCount,
                asksCount = data.allAsksCount,
                artifactsCount = data.allArtifactsCount,
                onSelectTab = { tab ->
                    haptics.tabSwitch()
                    actions.onSelectTab(tab)
                    actions.onOpenChange(false)
                },
            )
        }

        if (data.orgs.isEmpty()) {
            data.projects.forEach { SidebarProjectBranch(it, under = null, activeTab, data, actions) }
        }
        data.orgs.forEach { org ->
            SidebarOrgHeading(org)
            org.projects.forEach { SidebarProjectBranch(it, under = org, activeTab, data, actions) }
        }

        if (data.hosts.isNotEmpty()) {
            val allHostsSelected = data.hosts.none { it.selected }
            SidebarHostsHeader(
                showAllChip = !data.singleHost,
                allSelected = allHostsSelected,
                onSelectAll = {
                    haptics.tabSwitch()
                    actions.onSelectHost(null)
                },
                onManageHosts = {
                    haptics.tabSwitch()
                    actions.onOpenChange(false)
                    actions.onOpenHosts()
                },
            )
            data.hosts.forEach { host ->
                SidebarHostRow(
                    host = host,
                    singleHost = data.singleHost,
                    onClick = {
                        haptics.tabSwitch()
                        if (data.singleHost) {
                            actions.onOpenChange(false)
                            actions.onOpenHosts()
                        } else {
                            actions.onSelectHost(if (host.selected) null else host.core)
                        }
                    },
                )
            }
        }
    }
}

@Composable
private fun SidebarProjectBranch(
    project: SidebarProject,
    under: SidebarOrg?,
    activeTab: HomeTab,
    data: HomeSidebarData,
    actions: HomeSidebarActions,
) {
    val haptics = LocalHaptics.current
    val selected = data.selectedProjectKey == project.key
    SidebarProjectRow(
        project = project,
        under = under,
        selected = selected,
        onClick = {
            haptics.tabSwitch()
            if (selected) actions.onOpenChange(false) else actions.onSelectProject(project.key)
        },
    )
    if (selected) {
        SidebarTreeChildren(
            activeTab = activeTab,
            agentsCount = project.agentCount,
            asksCount = project.asksCount,
            artifactsCount = project.artifactsCount,
            onSelectTab = { tab ->
                haptics.tabSwitch()
                actions.onSelectTab(tab)
                actions.onOpenChange(false)
            },
        )
    }
}

@Composable
private fun SidebarHostsHeader(
    showAllChip: Boolean,
    allSelected: Boolean,
    onSelectAll: () -> Unit,
    onManageHosts: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        modifier = Modifier.fillMaxWidth().padding(start = 18.dp, end = 12.dp, top = 16.dp, bottom = 4.dp),
    ) {
        Text(
            text = "HOSTS",
            style = SikemuxTheme.typography.ui(11f, FontWeight.Medium).copy(letterSpacing = 1.76.sp),
            color = palette.tertiary,
        )
        Hairline(modifier = Modifier.weight(1f))
        if (showAllChip) {
            Box(
                contentAlignment = Alignment.Center,
                modifier =
                    Modifier
                        .height(22.dp)
                        .clip(ALL_HOSTS_CHIP_SHAPE)
                        .background(if (allSelected) palette.active else Color.Transparent)
                        .clickable(role = Role.Button, onClick = onSelectAll)
                        .semantics {
                            contentDescription = "All hosts"
                            selected = allSelected
                        }
                        .padding(horizontal = 8.dp),
            ) {
                Text(
                    text = "All",
                    style = SikemuxTheme.typography.ui(11.5f, FontWeight.Medium),
                    color = if (allSelected) palette.ink else palette.tertiary,
                )
            }
        }
        Box(
            contentAlignment = Alignment.Center,
            modifier =
                Modifier
                    .size(30.dp)
                    .clip(HOSTS_MORE_BUTTON_SHAPE)
                    .clickable(role = Role.Button, onClick = onManageHosts)
                    .semantics { contentDescription = "Manage hosts" },
        ) {
            BrandMark(vector = PhoneIcons.More, size = 16.dp, tint = palette.tertiary)
        }
    }
}
