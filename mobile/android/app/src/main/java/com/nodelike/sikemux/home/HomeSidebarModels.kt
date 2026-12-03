package com.nodelike.sikemux.home

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.ProjectInfo
import com.nodelike.sikemux.core.SharedOrg
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme

private const val ORG_HUE_HASH_MULTIPLIER = 31
private const val FULL_HUE_DEGREES = 360
private const val ORG_BG_SATURATION = 0.5f
private const val ORG_BG_LIGHTNESS = 0.5f
private const val ORG_BG_ALPHA = 0.2f
private const val ORG_TEXT_SATURATION = 0.6f
private const val ORG_TEXT_LIGHTNESS = 0.68f
private val ORG_MARK_RADIUS = 4.dp

@Immutable
data class SidebarProject(
    val key: String,
    val name: String,
    val shared: SharedOrg? = null,
    val agentCount: Int = 0,
    val pathsByCore: Map<String, Set<String>> = emptyMap(),
    val projectIdsByCore: Map<String, Set<String>> = emptyMap(),
    val primaryProject: ProjectInfo? = null,
) {
    val allPaths: Set<String>
        get() = pathsByCore.values.flatten().toSet()
}

@Immutable
data class HomeSidebarData(
    val agentsCount: Int = 0,
    val asksCount: Int = 0,
    val artifactsCount: Int = 0,
    val projects: List<SidebarProject> = emptyList(),
    val selectedProjectKey: String? = null,
    val hostsSummary: String = "",
)

fun buildSidebarProjects(
    hostEntries: List<UnifiedHostEntry>,
    activeEntry: UnifiedHostEntry?,
): List<SidebarProject> {
    if (activeEntry != null) {
        return singleHostSidebarProjects(activeEntry)
    }
    return unifiedSidebarProjects(hostEntries)
}

private fun singleHostSidebarProjects(entry: UnifiedHostEntry): List<SidebarProject> {
    val view = entry.view ?: return emptyList()
    val openCounts = openAgentCountsByProject(view)
    return view.workspace.projects.map { project ->
        val count = openCounts[project.id] ?: (project.agents?.toInt()?.coerceAtLeast(0) ?: 0)
        SidebarProject(
            key = project.id,
            name = project.name,
            shared = project.shared,
            agentCount = count,
            pathsByCore = mapOf(entry.core to setOf(project.path)),
            projectIdsByCore = mapOf(entry.core to setOf(project.id)),
            primaryProject = project,
        )
    }
}

private data class FoldedSidebarGroup(
    val key: String,
    var name: String,
    var shared: SharedOrg?,
    var primaryRank: Int,
    var primaryChiefCount: Long,
    var hasPrimaryOwner: Boolean,
    var primaryProject: ProjectInfo,
    val firstHostIndex: Int,
    val firstProjectIndex: Int,
    val pathsByCore: MutableMap<String, MutableSet<String>>,
    val projectIdsByCore: MutableMap<String, MutableSet<String>>,
    val openAgentIds: MutableSet<String>,
    var fallbackAgentCount: Int,
)

private fun unifiedSidebarProjects(hosts: List<UnifiedHostEntry>): List<SidebarProject> {
    val groups = mutableListOf<FoldedSidebarGroup>()
    val byIdentity = HashMap<String, FoldedSidebarGroup>()

    hosts.forEachIndexed { hostIndex, host ->
        val view = host.view ?: return@forEachIndexed
        val openByProject = openAgentIdsByProject(view)
        view.workspace.projects.forEachIndexed { projectIndex, project ->
            val identity = project.identity?.takeIf { it.isNotEmpty() }
            val existing = identity?.let(byIdentity::get)
            val projectRank = projectStandingRank(project)
            val openIds = openByProject[project.id].orEmpty()
            val isOwner = project.chief != null && project.chiefHome == null
            val chiefCount = project.chiefCount ?: 0L

            if (existing != null) {
                if (projectRank < existing.primaryRank) existing.primaryRank = projectRank
                if (isOwner && (!existing.hasPrimaryOwner || chiefCount > existing.primaryChiefCount)) {
                    existing.name = project.name
                    existing.shared = project.shared ?: existing.shared
                    existing.primaryProject = project
                    existing.primaryChiefCount = chiefCount
                    existing.hasPrimaryOwner = true
                } else if (existing.shared == null && project.shared != null) {
                    existing.shared = project.shared
                }
                existing.pathsByCore.getOrPut(host.core) { LinkedHashSet() }.add(project.path)
                existing.projectIdsByCore.getOrPut(host.core) { LinkedHashSet() }.add(project.id)
                existing.openAgentIds.addAll(openIds)
                existing.fallbackAgentCount = maxOf(existing.fallbackAgentCount, project.agents?.toInt() ?: 0)
            } else {
                val key = if (identity != null) "id:$identity" else "${host.core}:${project.id}"
                val group =
                    FoldedSidebarGroup(
                        key = key,
                        name = project.name,
                        shared = project.shared,
                        primaryRank = projectRank,
                        primaryChiefCount = chiefCount,
                        hasPrimaryOwner = isOwner,
                        primaryProject = project,
                        firstHostIndex = hostIndex,
                        firstProjectIndex = projectIndex,
                        pathsByCore = mutableMapOf(host.core to linkedSetOf(project.path)),
                        projectIdsByCore = mutableMapOf(host.core to linkedSetOf(project.id)),
                        openAgentIds = LinkedHashSet(openIds),
                        fallbackAgentCount = project.agents?.toInt() ?: 0,
                    )
                groups.add(group)
                if (identity != null) byIdentity[identity] = group
            }
        }
    }

    groups.sortWith(compareBy<FoldedSidebarGroup>({ it.primaryRank }, { it.firstHostIndex }, { it.firstProjectIndex }))
    return groups.map { group ->
        SidebarProject(
            key = group.key,
            name = group.name,
            shared = group.shared,
            agentCount = maxOf(group.openAgentIds.size, group.fallbackAgentCount).coerceAtLeast(0),
            pathsByCore = group.pathsByCore.mapValues { (_, paths) -> paths.toSet() },
            projectIdsByCore = group.projectIdsByCore.mapValues { (_, ids) -> ids.toSet() },
            primaryProject = group.primaryProject,
        )
    }
}

private fun openAgentCountsByProject(view: DeviceView): Map<String, Int> =
    openAgentIdsByProject(view).mapValues { (_, ids) -> ids.size }

private fun openAgentIdsByProject(view: DeviceView): Map<String, MutableSet<String>> {
    val map = HashMap<String, MutableSet<String>>()
    for (agent in view.inbox.agents) {
        val projectId = agent.project
        val open = agent.chief != true && agent.snoozedUntil == null && agent.settledAt == null
        if (open && projectId != null) {
            map.getOrPut(projectId) { LinkedHashSet() }.add(agent.agentId)
        }
    }
    return map
}

fun countActiveAgents(
    hostEntries: List<UnifiedHostEntry>,
    activeEntry: UnifiedHostEntry?,
    selectedProject: SidebarProject?,
): Int {
    if (activeEntry != null) {
        return countSingleHostActiveAgents(activeEntry.view, selectedProject?.primaryProject?.id)
    }
    return countUnifiedActiveAgents(hostEntries, selectedProject)
}

private fun countSingleHostActiveAgents(
    view: DeviceView?,
    projectId: String?,
): Int {
    if (view == null) return 0
    return view.inbox.agents.count { agent ->
        isOpenWorkerAgent(agent) && (projectId == null || agent.project == projectId)
    }
}

private fun countUnifiedActiveAgents(
    hostEntries: List<UnifiedHostEntry>,
    selectedProject: SidebarProject?,
): Int {
    val seen = HashSet<String>()
    for (host in hostEntries) {
        val agents = host.view?.inbox?.agents.orEmpty()
        val allowedIds = selectedProject?.projectIdsByCore?.get(host.core)
        for (agent in agents) {
            val inProject = selectedProject == null || (allowedIds != null && agent.project in allowedIds)
            if (isOpenWorkerAgent(agent) && inProject) {
                seen.add(agent.agentId)
            }
        }
    }
    return seen.size
}

private fun isOpenWorkerAgent(agent: com.nodelike.sikemux.core.AgentShown): Boolean =
    agent.chief != true && agent.snoozedUntil == null && agent.settledAt == null

fun countPendingAsks(
    hostEntries: List<UnifiedHostEntry>,
    activeEntry: UnifiedHostEntry?,
    selectedProject: SidebarProject?,
): Int {
    if (activeEntry != null) {
        val view = activeEntry.view ?: return 0
        val project = selectedProject?.primaryProject
        if (project == null) return openCallsOf(view).size
        return project.calls?.toInt()
            ?: openCallsOf(view).count { it.project == project.path || it.project == project.id }
    }
    if (selectedProject == null) {
        return hostEntries.sumOf { openCallsOf(it.view).size }
    }
    return hostEntries.sumOf { host ->
        val paths = selectedProject.pathsByCore[host.core].orEmpty()
        val ids = selectedProject.projectIdsByCore[host.core].orEmpty()
        if (paths.isEmpty() && ids.isEmpty()) {
            0
        } else {
            openCallsOf(host.view).count { it.project in paths || it.project in ids }
        }
    }
}

fun buildHostsOnlineSummary(
    hostEntries: List<UnifiedHostEntry>,
    unpairedCount: Int,
): String {
    val total = hostEntries.size + unpairedCount
    if (total <= 1) {
        val only = hostEntries.firstOrNull() ?: return "Offline"
        return when {
            only.showOnline -> "Online"
            only.connecting -> "Connecting…"
            else -> "Offline"
        }
    }
    val online = hostEntries.count { it.showOnline }
    return "$online of $total online"
}

@Composable
fun ProjectGlyph(
    shared: SharedOrg?,
    size: Dp,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val sharedName = shared?.name?.takeIf { it.isNotBlank() }
    if (shared != null && sharedName != null) {
        val hue = remember(shared.org) { orgHueDegrees(shared.org) }
        val background = remember(hue) { Color.hsl(hue, ORG_BG_SATURATION, ORG_BG_LIGHTNESS, ORG_BG_ALPHA) }
        val foreground = remember(hue) { Color.hsl(hue, ORG_TEXT_SATURATION, ORG_TEXT_LIGHTNESS, 1f) }
        val letter = remember(sharedName) { sharedName.first().uppercase() }
        Box(
            contentAlignment = Alignment.Center,
            modifier = modifier.size(size).clip(RoundedCornerShape(ORG_MARK_RADIUS)).background(background),
        ) {
            Text(
                text = letter,
                style = SikemuxTheme.typography.ui(size.value * 0.56f, FontWeight.SemiBold),
                color = foreground,
                lineHeight = (size.value * 0.65f).sp,
            )
        }
    } else {
        BrandMark(vector = PhoneIcons.Folder, size = size, tint = palette.live, modifier = modifier)
    }
}

@Composable
fun SettingsOrb(
    size: Dp,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val brush =
        remember(palette.accent, palette.ground) {
            val highlight = lerp(palette.accent, Color.White, 0.34f)
            val mid = lerp(palette.accent, Color.Black, 0.14f)
            val shadow = lerp(palette.accent, palette.ground, 0.62f)
            Brush.radialGradient(
                colorStops = arrayOf(0f to highlight, 0.45f to mid, 1f to shadow),
                center = Offset(0.30f, 0.28f),
            )
        }
    Box(
        modifier =
            modifier
                .size(size)
                .clip(CircleShape)
                .background(brush),
    )
}

private fun orgHueDegrees(orgId: String): Float {
    var hash = 0u
    orgId.codePoints().forEach { codePoint ->
        hash = hash * ORG_HUE_HASH_MULTIPLIER.toUInt() + codePoint.toUInt()
    }
    return (hash % FULL_HUE_DEGREES.toUInt()).toFloat()
}
