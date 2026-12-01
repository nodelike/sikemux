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
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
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
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.ProjectInfo
import com.nodelike.sikemux.core.ProjectStanding
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ProjectSheet(
    hostName: String,
    view: DeviceView,
    chosenProjectId: String?,
    allDescription: String,
    offeredProviders: List<String>,
    chosenProvider: String,
    onChooseProvider: (String) -> Unit,
    onChooseProject: (String?) -> Unit,
    onDismiss: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current
    var query by remember { mutableStateOf("") }
    val needle = query.trim().lowercase()
    val projects = view.workspace.projects
    val matched =
        remember(projects, needle) {
            if (needle.isEmpty()) {
                projects
            } else {
                projects.filter { "${it.name} ${it.path}".lowercase().contains(needle) }
            }
        }
    val showAll = needle.isEmpty()

    SikemuxSheet(
        onDismissRequest = onDismiss,
        header = {
            if (offeredProviders.size > 1) {
                ProviderTiles(
                    offered = offeredProviders,
                    chosen = chosenProvider,
                    onChoose = { provider ->
                        haptics.tabSwitch()
                        onChooseProvider(provider)
                    },
                )
            }

            Row(
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
                modifier =
                    Modifier
                        .fillMaxWidth()
                        .padding(horizontal = SikemuxSpace.s1, vertical = SikemuxSpace.s2),
            ) {
                Text(text = "Projects", style = typography.heading, color = palette.ink)
                Text(text = hostName, style = typography.meta, color = palette.tertiary, maxLines = 1)
            }

            ProjectSearchField(
                query = query,
                onQueryChange = { query = it },
                onSubmit = {
                    matched.firstOrNull()?.let { first ->
                        haptics.tabSwitch()
                        onChooseProject(first.id)
                    }
                },
            )
        },
    ) {
        Column(
            modifier =
                Modifier
                    .fillMaxWidth()
                    .padding(top = SikemuxSpace.s3)
                    .verticalScroll(rememberScrollState()),
        ) {
            val groupShape = RoundedCornerShape(SikemuxRadius.card)
            if (showAll || matched.isNotEmpty()) {
                Column(
                    modifier =
                        Modifier
                            .fillMaxWidth()
                            .clip(groupShape)
                            .background(palette.raised)
                            .border(1.dp, palette.border, groupShape),
                ) {
                    if (showAll) {
                        AllProjectsRow(
                            detail = allDescription,
                            selected = chosenProjectId == null,
                            onClick = {
                                haptics.tabSwitch()
                                onChooseProject(null)
                            },
                        )
                    }
                    matched.forEachIndexed { index, project ->
                        if (showAll || index > 0) Hairline()
                        ProjectPickerRow(
                            view = view,
                            project = project,
                            selected = project.id == chosenProjectId,
                            onClick = {
                                haptics.tabSwitch()
                                onChooseProject(project.id)
                            },
                        )
                    }
                }
            } else {
                Text(
                    text = "No open project matches.",
                    style = typography.meta,
                    color = palette.tertiary,
                    textAlign = TextAlign.Center,
                    modifier = Modifier.fillMaxWidth().padding(vertical = SikemuxSpace.s6),
                )
            }
        }
    }
}

@Composable
private fun ProviderTiles(
    offered: List<String>,
    chosen: String,
    onChoose: (String) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val shape = RoundedCornerShape(SikemuxRadius.control)

    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
        modifier = Modifier.fillMaxWidth().padding(top = SikemuxSpace.s1, bottom = SikemuxSpace.s3),
    ) {
        (listOf("all") + offered).forEach { provider ->
            val on = provider == chosen
            val label = if (provider == "all") "All agents" else providerLabel(provider)
            Box(
                contentAlignment = Alignment.Center,
                modifier =
                    Modifier
                        .weight(1f)
                        .height(44.dp)
                        .clip(shape)
                        .background(if (on) palette.active else palette.raised)
                        .border(1.dp, if (on) palette.borderStrong else palette.border, shape)
                        .clickable(role = Role.Button, onClick = { onChoose(provider) })
                        .semantics {
                            contentDescription = label
                            selected = on
                        },
            ) {
                if (provider == "all") {
                    Text(
                        text = "All",
                        style = typography.ui(13.5f, FontWeight.Medium),
                        color = if (on) palette.ink else palette.secondary,
                    )
                } else {
                    AgentFaceMark(provider = provider, size = 20.dp)
                }
            }
        }
    }
}

@Composable
private fun ProjectSearchField(
    query: String,
    onQueryChange: (String) -> Unit,
    onSubmit: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val shape = RoundedCornerShape(SikemuxRadius.row)

    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .height(44.dp)
                .clip(shape)
                .background(palette.sunken)
                .border(1.dp, if (query.isNotEmpty()) palette.borderSelected else palette.border, shape)
                .padding(horizontal = SikemuxSpace.s3),
    ) {
        BrandMark(vector = PhoneIcons.Search, size = 16.dp, tint = palette.tertiary)
        Box(modifier = Modifier.weight(1f)) {
            if (query.isEmpty()) {
                Text(
                    text = "Search projects…",
                    style = typography.ui(15.5f),
                    color = palette.tertiary,
                )
            }
            BasicTextField(
                value = query,
                onValueChange = onQueryChange,
                singleLine = true,
                textStyle = typography.ui(15.5f).copy(color = palette.ink),
                cursorBrush = SolidColor(palette.accent),
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Go),
                keyboardActions = KeyboardActions(onGo = { onSubmit() }),
                modifier = Modifier.fillMaxWidth(),
            )
        }
    }
}

@Composable
private fun AllProjectsRow(
    detail: String,
    selected: Boolean,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .defaultMinSize(minHeight = 56.dp)
                .background(if (selected) palette.active else Color.Transparent)
                .clickable(role = Role.Button, onClick = onClick)
                .padding(horizontal = SikemuxSpace.s3h, vertical = SikemuxSpace.s2)
                .semantics { this.selected = selected },
    ) {
        BrandMark(vector = PhoneIcons.DrawnFolders, size = 16.dp, tint = palette.live)
        Column(modifier = Modifier.weight(1f)) {
            Text(text = "All projects", style = typography.ui(15f, FontWeight.Medium), color = palette.ink)
            if (detail.isNotBlank()) {
                Text(text = detail, style = typography.meta, color = palette.tertiary, maxLines = 1)
            }
        }
        if (selected) {
            BrandMark(vector = PhoneIcons.Check, size = 16.dp, tint = palette.ink)
        }
    }
}

@Composable
private fun ProjectPickerRow(
    view: DeviceView,
    project: ProjectInfo,
    selected: Boolean,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .defaultMinSize(minHeight = 56.dp)
                .background(if (selected) palette.active else Color.Transparent)
                .clickable(role = Role.Button, onClick = onClick)
                .padding(horizontal = SikemuxSpace.s3h, vertical = SikemuxSpace.s2)
                .semantics { this.selected = selected },
    ) {
        BrandMark(vector = PhoneIcons.Folder, size = 16.dp, tint = palette.live)
        Column(modifier = Modifier.weight(1f)) {
            Text(
                text = project.name,
                style = typography.ui(15f, FontWeight.Medium),
                color = palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                text = shortenHomePath(project.path),
                style = typography.mono(11.5f),
                color = palette.tertiary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        ProjectTail(view = view, project = project)
        if (selected) {
            BrandMark(vector = PhoneIcons.Check, size = 16.dp, tint = palette.ink)
        }
    }
}

@Composable
fun ProjectTail(
    view: DeviceView,
    project: ProjectInfo,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val chats = remember(view, project.id) { view.chats.filter { projectOf(view, it.agentId) == project.id } }
    val terminals = remember(view, project.id) { view.sessions.count { it.project == project.id && it.running } }
    if (chats.isEmpty() && terminals == 0) return

    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
        verticalAlignment = Alignment.CenterVertically,
        modifier = modifier,
    ) {
        if (project.standing == ProjectStanding.NEEDS_YOU) {
            StatusDot(color = palette.warn, size = 7.dp)
        }
        if (chats.isNotEmpty()) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                chats.take(3).forEachIndexed { index, chat ->
                    Box(modifier = if (index > 0) Modifier.offset(x = (-4 * index).dp) else Modifier) {
                        AgentFaceMark(provider = chat.provider, size = 16.dp)
                    }
                }
            }
        } else {
            Row(
                horizontalArrangement = Arrangement.spacedBy(3.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                BrandMark(vector = PhoneIcons.Command, size = 13.dp, tint = palette.tertiary)
                Text(text = terminals.toString(), style = typography.meta, color = palette.tertiary)
            }
        }
    }
}

private val HOME_PREFIX_REGEX = Regex("""^/(Users|home)/[^/]+""")

private fun shortenHomePath(path: String): String = HOME_PREFIX_REGEX.replaceFirst(path, "~")
