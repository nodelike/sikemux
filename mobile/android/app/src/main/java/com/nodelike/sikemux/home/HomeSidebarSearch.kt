package com.nodelike.sikemux.home

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.chat.TurnMark
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.formatAgeShort
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.WorkingSquares
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.launch

private val SEARCH_ROW_SHAPE = RoundedCornerShape(10.dp)

@Composable
internal fun HomeSidebarSearchBody(
    query: String,
    data: HomeSidebarData,
    hub: Hub,
    nowMs: Long,
    onSelectProject: (String) -> Unit,
    onOpenAgent: (core: String, agentId: String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val scope = rememberCoroutineScope()
    var resumingKey by remember { mutableStateOf<String?>(null) }
    var resumeNote by remember { mutableStateOf<Pair<String, Boolean>?>(null) }

    val trimmed = query.trim()
    val needle = trimmed.lowercase()

    fun resumeRecent(chat: SidebarSearchRecent) {
        if (resumingKey != null) return
        val errorNote = validateSidebarResume(chat, hub.live(chat.core).connection != null)
        if (errorNote != null) {
            haptics.errorReject()
            resumeNote = errorNote
            return
        }
        val connection = hub.live(chat.core).connection ?: return
        haptics.tabSwitch()
        resumeNote = null
        resumingKey = chat.key
        scope.launch {
            try {
                onOpenAgent(chat.core, connection.resumeChat(chat.chatId))
            } catch (error: Throwable) {
                haptics.errorReject()
                resumeNote = problemOf(error) to true
            } finally {
                resumingKey = null
            }
        }
    }

    val matches = remember(data, needle) { filterSidebarSearch(data, needle) }

    Column(
        modifier = modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(bottom = 16.dp),
    ) {
        if (needle.isEmpty()) {
            SidebarSearchMessage("Type a project, an agent or a chat.")
            return@Column
        }
        if (matches.isEmpty) {
            SidebarSearchMessage("Nothing matches \"$trimmed\".")
        } else {
            SidebarSearchMatchSections(
                matches = matches,
                needle = needle,
                resumingKey = resumingKey,
                nowMs = nowMs,
                onSelectProject = onSelectProject,
                onOpenAgent = onOpenAgent,
                onResumeRecent = ::resumeRecent,
            )
        }
        resumeNote?.let { (message, failed) ->
            Text(
                text = message,
                style = SikemuxTheme.typography.ui(12.5f),
                color = if (failed) palette.danger else palette.tertiary,
                modifier = Modifier.padding(horizontal = 18.dp, vertical = 10.dp),
            )
        }
    }
}

private data class SidebarSearchMatches(
    val projects: List<SidebarProject>,
    val agents: List<SidebarSearchAgent>,
    val recents: List<SidebarSearchRecent>,
) {
    val isEmpty: Boolean
        get() = projects.isEmpty() && agents.isEmpty() && recents.isEmpty()
}

private fun filterSidebarSearch(
    data: HomeSidebarData,
    needle: String,
): SidebarSearchMatches {
    if (needle.isEmpty()) return SidebarSearchMatches(emptyList(), emptyList(), emptyList())
    val projects = data.projects.filter { it.name.lowercase().contains(needle) }
    val agents =
        data.searchAgents.filter { agent ->
            agent.title.lowercase().contains(needle) ||
                agent.name.lowercase().contains(needle) ||
                "@${agent.name}".lowercase().contains(needle) ||
                agent.projectName?.lowercase()?.contains(needle) == true
        }
    val recents =
        data.searchRecents.filter { chat ->
            chat.title.lowercase().contains(needle) ||
                chat.projectName?.lowercase()?.contains(needle) == true
        }
    return SidebarSearchMatches(projects, agents, recents)
}

private fun validateSidebarResume(
    chat: SidebarSearchRecent,
    connected: Boolean,
): Pair<String, Boolean>? =
    when {
        !chat.fullAccess -> "This phone can only watch ${chat.hostName}." to false
        !connected -> "Not connected to the host." to true
        else -> null
    }

@Composable
private fun SidebarSearchMessage(text: String) {
    Text(
        text = text,
        style = SikemuxTheme.typography.ui(13.5f),
        color = SikemuxTheme.palette.tertiary,
        modifier = Modifier.padding(horizontal = 18.dp, vertical = 14.dp),
    )
}

@Composable
private fun SidebarSearchMatchSections(
    matches: SidebarSearchMatches,
    needle: String,
    resumingKey: String?,
    nowMs: Long,
    onSelectProject: (String) -> Unit,
    onOpenAgent: (core: String, agentId: String) -> Unit,
    onResumeRecent: (SidebarSearchRecent) -> Unit,
) {
    if (matches.projects.isNotEmpty()) {
        SidebarSectionLabel("PROJECTS")
        matches.projects.forEach { project ->
            SearchProjectRow(project = project, needle = needle, onClick = { onSelectProject(project.key) })
        }
    }
    if (matches.agents.isNotEmpty()) {
        SidebarSectionLabel("AGENTS", topPadding = if (matches.projects.isEmpty()) 6.dp else 16.dp)
        matches.agents.forEach { agent ->
            SearchAgentRow(
                agent = agent,
                needle = needle,
                nowMs = nowMs,
                onClick = { onOpenAgent(agent.core, agent.agentId) },
            )
        }
    }
    if (matches.recents.isNotEmpty()) {
        val topPad = if (matches.projects.isEmpty() && matches.agents.isEmpty()) 6.dp else 16.dp
        SidebarSectionLabel("RECENT", topPadding = topPad)
        matches.recents.forEach { chat ->
            SearchRecentRow(
                chat = chat,
                needle = needle,
                resuming = resumingKey == chat.key,
                nowMs = nowMs,
                onClick = { onResumeRecent(chat) },
            )
        }
    }
}

@Composable
private fun SearchProjectRow(
    project: SidebarProject,
    needle: String,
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
                .height(SIDEBAR_ROW_HEIGHT)
                .clip(SEARCH_ROW_SHAPE)
                .clickable(role = Role.Button, onClick = onClick)
                .padding(horizontal = 10.dp),
    ) {
        ProjectGlyph(org = project.org, size = 17.dp)
        Text(
            text = highlightedMatch(project.name, needle, palette.secondary, palette.ink),
            style = SikemuxTheme.typography.ui(14.5f, FontWeight.Medium).copy(letterSpacing = (-0.15).sp),
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        SidebarProjectTrailing(project)
    }
}

@Composable
private fun SearchAgentRow(
    agent: SidebarSearchAgent,
    needle: String,
    nowMs: Long,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(horizontal = 8.dp)
                .height(SIDEBAR_ROW_HEIGHT)
                .clip(SEARCH_ROW_SHAPE)
                .clickable(role = Role.Button, onClick = onClick)
                .padding(horizontal = 10.dp),
    ) {
        AgentFaceMark(
            provider = agent.provider,
            chief = agent.chief,
            size = 20.dp,
            turn = agent.turn,
            group = agent.group,
            moves = false,
        )
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            modifier = Modifier.weight(1f),
        ) {
            Text(
                text = highlightedMatch(agent.title, needle, palette.secondary, palette.ink),
                style = SikemuxTheme.typography.ui(14.5f, FontWeight.Medium).copy(letterSpacing = (-0.15).sp),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f, fill = false),
            )
            if (agent.name.isNotEmpty()) {
                Text(
                    text = highlightedMatch("@${agent.name}", needle, palette.tertiary, palette.ink),
                    style = SikemuxTheme.typography.ui(12.5f),
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        TurnMark(turn = agent.turn, nowMs = nowMs)
    }
}

@Composable
private fun SearchRecentRow(
    chat: SidebarSearchRecent,
    needle: String,
    resuming: Boolean,
    nowMs: Long,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(horizontal = 8.dp)
                .height(SIDEBAR_ROW_HEIGHT)
                .clip(SEARCH_ROW_SHAPE)
                .clickable(role = Role.Button, onClick = onClick)
                .padding(horizontal = 10.dp),
    ) {
        AgentFaceMark(provider = chat.provider, size = 20.dp)
        Text(
            text = highlightedMatch(chat.title, needle, palette.secondary, palette.ink),
            style = SikemuxTheme.typography.ui(14f),
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        val projectName = chat.projectName
        if (!projectName.isNullOrEmpty()) {
            Text(
                text = projectName,
                style = SikemuxTheme.typography.ui(12.5f),
                color = palette.tertiary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.widthIn(max = 92.dp),
            )
        }
        if (resuming) {
            WorkingSquares()
        } else {
            Text(
                text = formatAgeShort(chat.activeAt, nowMs),
                style = SikemuxTheme.typography.ui(12.5f).copy(fontFeatureSettings = "tnum"),
                color = palette.tertiary,
            )
        }
    }
}

private fun highlightedMatch(
    source: String,
    needle: String,
    baseColor: Color,
    matchColor: Color,
): AnnotatedString {
    val index = if (needle.isEmpty()) -1 else source.lowercase().indexOf(needle)
    if (index < 0) {
        return buildAnnotatedString {
            withStyle(SpanStyle(color = baseColor)) { append(source) }
        }
    }
    return buildAnnotatedString {
        withStyle(SpanStyle(color = baseColor)) { append(source.substring(0, index)) }
        withStyle(SpanStyle(color = matchColor)) { append(source.substring(index, index + needle.length)) }
        withStyle(SpanStyle(color = baseColor)) { append(source.substring(index + needle.length)) }
    }
}
