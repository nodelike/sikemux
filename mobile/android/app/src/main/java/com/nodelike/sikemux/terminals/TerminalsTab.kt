package com.nodelike.sikemux.terminals

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.ProjectInfo
import com.nodelike.sikemux.core.SessionInfo
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SectionLabel
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

@Immutable
data class TerminalHostInput(
    val core: String,
    val name: String,
    val view: DeviceView?,
    val stale: Boolean,
)

@Immutable
data class TerminalItem(
    val hostCore: String,
    val hostName: String,
    val stale: Boolean,
    val session: SessionInfo,
)

@Immutable
data class TerminalGroup(
    val projectName: String,
    val items: List<TerminalItem>,
    val singleHostName: String?,
)

fun groupSingleHostTerminals(
    core: String,
    hostName: String,
    view: DeviceView,
    scope: ProjectInfo?,
    stale: Boolean = false,
): List<TerminalGroup> {
    val projectById = view.workspace.projects.associate { it.id to it.name }
    val buckets = LinkedHashMap<String, MutableList<TerminalItem>>()
    for (session in view.sessions) {
        if (scope != null && session.project != scope.id) continue
        val projectName = session.project?.let(projectById::get) ?: "Other"
        buckets.getOrPut(projectName) { mutableListOf() }.add(
            TerminalItem(
                hostCore = core,
                hostName = hostName,
                stale = stale,
                session = session,
            ),
        )
    }
    return buckets.entries.map { (project, items) ->
        TerminalGroup(projectName = project, items = items, singleHostName = hostName)
    }
}

fun groupUnifiedTerminals(hosts: List<TerminalHostInput>): List<TerminalGroup> {
    val buckets = LinkedHashMap<String, MutableList<TerminalItem>>()
    for (host in hosts) {
        val view = host.view ?: continue
        val projectById = view.workspace.projects.associate { it.id to it.name }
        for (session in view.sessions) {
            val projectName = session.project?.let(projectById::get) ?: "Other"
            buckets.getOrPut(projectName) { mutableListOf() }.add(
                TerminalItem(
                    hostCore = host.core,
                    hostName = host.name,
                    stale = host.stale,
                    session = session,
                ),
            )
        }
    }
    return buckets.entries.map { (project, items) ->
        val distinctCores = items.mapTo(HashSet()) { it.hostCore }
        val singleHost = if (distinctCores.size == 1) items.first().hostName else null
        TerminalGroup(projectName = project, items = items, singleHostName = singleHost)
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SingleHostTerminalsTab(
    core: String,
    hostName: String,
    view: DeviceView,
    scope: ProjectInfo?,
    refreshing: Boolean,
    onRefresh: () -> Unit,
    modifier: Modifier = Modifier,
    stale: Boolean = false,
) {
    val haptics = LocalHaptics.current
    val groups =
        remember(core, hostName, view.sessions, view.workspace.projects, scope?.id, stale) {
            groupSingleHostTerminals(core, hostName, view, scope, stale)
        }

    PullToRefreshBox(
        isRefreshing = refreshing,
        onRefresh = {
            haptics.pullThreshold()
            onRefresh()
        },
        modifier = modifier.fillMaxSize(),
    ) {
        TerminalsListContent(
            groups = groups,
            showHostTags = false,
            hideProjectHeaders = scope != null,
            emptyText = if (scope != null) "No terminals in ${scope.name}." else "No terminals open.",
        )
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun UnifiedTerminalsTab(
    hosts: List<TerminalHostInput>,
    showHostTags: Boolean,
    refreshing: Boolean,
    onRefresh: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val haptics = LocalHaptics.current
    val groups = remember(hosts) { groupUnifiedTerminals(hosts) }

    PullToRefreshBox(
        isRefreshing = refreshing,
        onRefresh = {
            haptics.pullThreshold()
            onRefresh()
        },
        modifier = modifier.fillMaxSize(),
    ) {
        TerminalsListContent(
            groups = groups,
            showHostTags = showHostTags,
            hideProjectHeaders = false,
            emptyText = "No terminals open.",
        )
    }
}

@Composable
private fun TerminalsListContent(
    groups: List<TerminalGroup>,
    showHostTags: Boolean,
    hideProjectHeaders: Boolean,
    emptyText: String,
) {
    if (groups.isEmpty()) {
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier.fillMaxSize().padding(horizontal = SikemuxSpace.s6),
        ) {
            Column(
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
            ) {
                BrandMark(
                    vector = PhoneIcons.Terminal,
                    size = 24.dp,
                    tint = SikemuxTheme.palette.tertiary,
                )
                Text(
                    text = emptyText,
                    style = SikemuxTheme.typography.meta,
                    color = SikemuxTheme.palette.tertiary,
                    textAlign = TextAlign.Center,
                )
            }
        }
        return
    }

    LazyColumn(
        contentPadding =
            PaddingValues(
                start = SikemuxSpace.s4,
                end = SikemuxSpace.s4,
                bottom = SikemuxSpace.s6,
            ),
        modifier = Modifier.fillMaxSize(),
    ) {
        groups.forEach { group ->
            if (hideProjectHeaders) {
                item(key = "spacer:${group.projectName}", contentType = "spacer") {
                    Spacer(modifier = Modifier.height(SikemuxSpace.s2))
                }
            } else {
                item(key = "hdr:${group.projectName}", contentType = "header") {
                    SectionLabel(
                        text = group.projectName,
                        action =
                            if (showHostTags && group.singleHostName != null) {
                                { TerminalHostChip(name = group.singleHostName) }
                            } else {
                                null
                            },
                    )
                }
            }
            items(
                items = group.items,
                key = { "${it.hostCore}:${it.session.id}" },
                contentType = { "terminal" },
            ) { entry ->
                TerminalRow(
                    session = entry.session,
                    hostTag = if (showHostTags && group.singleHostName == null) entry.hostName else null,
                    stale = entry.stale,
                    modifier = Modifier.fillMaxWidth().padding(vertical = 1.dp),
                )
            }
        }
    }
}
