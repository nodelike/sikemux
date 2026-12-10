package com.nodelike.sikemux.home

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.haptics.LocalHaptics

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

        data.projects.forEach { project ->
            val selected = data.selectedProjectKey == project.key
            SidebarProjectRow(
                project = project,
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

        if (data.hosts.isNotEmpty()) {
            SidebarHostsHeader(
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
