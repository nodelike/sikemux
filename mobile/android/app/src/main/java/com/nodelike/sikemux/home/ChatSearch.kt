package com.nodelike.sikemux.home

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.FoundLine
import com.nodelike.sikemux.core.HostCalls
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.ProjectInfo
import com.nodelike.sikemux.core.RecentChatsParams
import com.nodelike.sikemux.core.RecentInfo
import com.nodelike.sikemux.core.formatAgeShort
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.ListRow
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.WorkingSquares
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

private const val TYPING_REST_MS = 150L
private const val SEARCH_LIMIT = 50L

@Composable
fun ChatSearch(
    core: String,
    view: DeviceView,
    scopeProject: ProjectInfo?,
    fullAccess: Boolean,
    hostName: String,
    hub: Hub,
    nowMs: Long,
    onOpenChat: (core: String, agentId: String, pendingFind: FoundLine?) -> Unit,
    onClose: () -> Unit,
    modifier: Modifier = Modifier,
    backEnabled: Boolean = true,
) {
    val haptics = LocalHaptics.current
    BackHandler(enabled = backEnabled) {
        haptics.tabSwitch()
        onClose()
    }
    val scope = rememberCoroutineScope()
    val focusRequester = remember { FocusRequester() }

    var query by remember { mutableStateOf("") }
    var answered by remember { mutableStateOf<SearchResultState?>(null) }
    var resumingId by remember { mutableStateOf<String?>(null) }
    var note by remember { mutableStateOf<Pair<String, Boolean>?>(null) }

    val words = query.trim().lowercase()
    val connection = hub.live(core).connection

    LaunchedEffect(Unit) { runCatching { focusRequester.requestFocus() } }

    LaunchedEffect(words, connection, scopeProject?.id) {
        if (words.isEmpty() || connection == null) return@LaunchedEffect
        runSearchQuery(
            connection = connection,
            projectId = scopeProject?.id,
            words = words,
            current = { answered },
            update = { answered = it },
        )
    }

    val currentResult = answered?.takeIf { it.words == words }
    val said = currentResult?.said.orEmpty()
    val groups = remember(currentResult, view) { buildSearchGroups(currentResult, view) }

    fun resumeChat(chat: RecentInfo) {
        if (resumingId != null) return
        val errorNote = validateSearchResume(fullAccess, hostName, hub.live(core).connection != null)
        if (errorNote != null) {
            haptics.errorReject()
            note = errorNote
            return
        }
        val liveConn = hub.live(core).connection ?: return
        haptics.tabSwitch()
        note = null
        resumingId = chat.id
        scope.launch {
            try {
                onOpenChat(core, liveConn.resumeChat(chat.id), said[chat.id])
            } catch (error: Throwable) {
                haptics.errorReject()
                note = problemOf(error) to true
            } finally {
                resumingId = null
            }
        }
    }

    Column(modifier = modifier.fillMaxSize().navigationBarsPadding().imePadding()) {
        ChatSearchHeader(
            query = query,
            onQueryChange = { query = it },
            focusRequester = focusRequester,
            onClose = {
                haptics.tabSwitch()
                onClose()
            },
        )
        ChatSearchResults(
            groups = groups,
            said = said,
            resumingId = resumingId,
            nowMs = nowMs,
            note = note,
            showEmpty = words.isNotEmpty() && currentResult?.complete == true && groups.isEmpty(),
            onOpenAgent = { agentId, line ->
                haptics.tabSwitch()
                onOpenChat(core, agentId, line)
            },
            onResumeChat = ::resumeChat,
            modifier = Modifier.weight(1f).fillMaxWidth(),
        )
    }
}

private suspend fun runSearchQuery(
    connection: uniffi.sikemux_mobile.ConnectionInterface,
    projectId: String?,
    words: String,
    current: () -> SearchResultState?,
    update: (SearchResultState) -> Unit,
) {
    val namesOnly = words.startsWith("@")
    val quick = queryRecentChats(connection, projectId, words, quick = true)
    if (quick != null) {
        val cur = current()
        if (cur == null || cur.words != words || !cur.complete) {
            update(searchResultFrom(words, quick, complete = namesOnly))
        }
    }
    if (namesOnly) return
    delay(TYPING_REST_MS)
    val full = queryRecentChats(connection, projectId, words, quick = false) ?: return
    val cur = current()
    update(if (cur != null && cur.words == words) cur.mergeWith(full) else searchResultFrom(words, full, true))
}

private fun validateSearchResume(
    fullAccess: Boolean,
    hostName: String,
    connected: Boolean,
): Pair<String, Boolean>? =
    when {
        !fullAccess -> "This phone can only watch $hostName." to false
        !connected -> "Not connected to the host." to true
        else -> null
    }

@Composable
private fun ChatSearchResults(
    groups: List<List<SearchHit>>,
    said: Map<String, FoundLine>,
    resumingId: String?,
    nowMs: Long,
    note: Pair<String, Boolean>?,
    showEmpty: Boolean,
    onOpenAgent: (String, FoundLine?) -> Unit,
    onResumeChat: (RecentInfo) -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    LazyColumn(
        contentPadding = PaddingValues(horizontal = SikemuxSpace.s4, vertical = SikemuxSpace.s2),
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier = modifier,
    ) {
        groups.forEachIndexed { groupIdx, group ->
            items(
                items = group,
                key = { "$groupIdx:${foundKey(it.found)}" },
                contentType = { if (it.agent != null) "agent" else "chat" },
            ) { hit ->
                SearchHitRow(
                    hit = hit,
                    foundLine = hit.found.chat?.let(said::get),
                    resumingId = resumingId,
                    nowMs = nowMs,
                    onOpenAgent = onOpenAgent,
                    onResumeChat = onResumeChat,
                )
            }
        }
        if (note != null) {
            item(key = "note", contentType = "note") {
                Text(
                    text = note.first,
                    style = typography.ui(12.5f),
                    color = if (note.second) palette.danger else palette.tertiary,
                    modifier = Modifier.padding(horizontal = SikemuxSpace.s2, vertical = SikemuxSpace.s2),
                )
            }
        }
        if (showEmpty) {
            item(key = "empty", contentType = "empty") {
                HomeEmptyState(icon = PhoneIcons.Search, text = "No chats match.")
            }
        }
    }
}

private suspend fun queryRecentChats(
    connection: uniffi.sikemux_mobile.ConnectionInterface,
    projectId: String?,
    words: String,
    quick: Boolean,
) = runCatching {
    HostCalls.invoke(
        connection,
        RecentChatsWireCall,
        RecentChatsParams(project = projectId, query = words, limit = SEARCH_LIMIT, quick = quick),
    )
}.getOrNull()

@Composable
private fun ChatSearchHeader(
    query: String,
    onQueryChange: (String) -> Unit,
    focusRequester: FocusRequester,
    onClose: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().padding(horizontal = SikemuxSpace.s4, vertical = SikemuxSpace.s2),
    ) {
        val shape = RoundedCornerShape(SikemuxRadius.row)
        Row(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
            verticalAlignment = Alignment.CenterVertically,
            modifier =
                Modifier
                    .weight(1f)
                    .height(40.dp)
                    .clip(shape)
                    .background(palette.sunken)
                    .border(1.dp, palette.borderSelected, shape)
                    .padding(horizontal = SikemuxSpace.s3),
        ) {
            BrandMark(vector = PhoneIcons.Search, size = 15.dp, tint = palette.tertiary)
            Box(modifier = Modifier.weight(1f)) {
                if (query.isEmpty()) {
                    Text(text = "Search chats…", style = typography.ui(15.5f), color = palette.tertiary)
                }
                BasicTextField(
                    value = query,
                    onValueChange = onQueryChange,
                    singleLine = true,
                    textStyle = typography.ui(15.5f).copy(color = palette.ink),
                    cursorBrush = SolidColor(palette.accent),
                    keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
                    modifier = Modifier.fillMaxWidth().focusRequester(focusRequester),
                )
            }
        }
        Text(
            text = "Cancel",
            style = typography.ui(15.5f),
            color = palette.accent,
            modifier = Modifier.clickable(role = Role.Button, onClick = onClose).padding(vertical = SikemuxSpace.s1h),
        )
    }
}

@Composable
private fun SearchHitRow(
    hit: SearchHit,
    foundLine: FoundLine?,
    resumingId: String?,
    nowMs: Long,
    onOpenAgent: (String, FoundLine?) -> Unit,
    onResumeChat: (RecentInfo) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val agent = hit.agent
    val chat = hit.chat
    when {
        agent != null -> {
            Column(modifier = Modifier.fillMaxWidth()) {
                ListRow(
                    title = if (agent.chief == true) CHIEF_ROLE else agent.title,
                    name = agent.name,
                    mark = {
                        AgentFaceMark(
                            provider = agent.cli,
                            chief = agent.chief == true,
                            size = 20.dp,
                            face = agent.face,
                            turn = agent.turn,
                            group = agent.group,
                            moves = false,
                        )
                    },
                    onClick = { onOpenAgent(agent.agentId, foundLine) },
                )
                if (foundLine != null) {
                    FoundLineText(
                        line = foundLine,
                        modifier = Modifier.padding(start = 38.dp, end = SikemuxSpace.s2, bottom = SikemuxSpace.s1),
                    )
                }
            }
        }
        chat != null -> {
            Column(modifier = Modifier.fillMaxWidth()) {
                ListRow(
                    title = chat.title,
                    mark = { AgentFaceMark(provider = chat.provider, size = 20.dp) },
                    end = {
                        if (resumingId == chat.id) {
                            WorkingSquares()
                        } else {
                            Text(
                                text = formatAgeShort(chat.activeAt, nowMs),
                                style = typography.ui(12f).copy(fontFeatureSettings = "tnum"),
                                color = palette.tertiary,
                            )
                        }
                    },
                    onClick = { onResumeChat(chat) },
                )
                if (foundLine != null) {
                    FoundLineText(
                        line = foundLine,
                        modifier = Modifier.padding(start = 38.dp, end = SikemuxSpace.s2, bottom = SikemuxSpace.s1),
                    )
                }
            }
        }
    }
}
