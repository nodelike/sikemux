package com.nodelike.sikemux.share

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.chat.transcript.ActivityStatusLine
import com.nodelike.sikemux.chat.transcript.AgentMarkIcon
import com.nodelike.sikemux.chat.transcript.ChatDetailFolding
import com.nodelike.sikemux.chat.transcript.ChatWords
import com.nodelike.sikemux.chat.transcript.FoldKeys
import com.nodelike.sikemux.chat.transcript.ImageViewerDialog
import com.nodelike.sikemux.chat.transcript.MessageRowCallbacks
import com.nodelike.sikemux.chat.transcript.ShownRows
import com.nodelike.sikemux.chat.transcript.SubagentChat
import com.nodelike.sikemux.chat.transcript.TranscriptCrew
import com.nodelike.sikemux.chat.transcript.TranscriptList
import com.nodelike.sikemux.chat.transcript.TranscriptRowContext
import com.nodelike.sikemux.chat.transcript.ViewerPicture
import com.nodelike.sikemux.chat.transcript.findSubagentCard
import com.nodelike.sikemux.core.AppConfig
import com.nodelike.sikemux.core.ChatDetail
import com.nodelike.sikemux.core.ChatDetailStore
import com.nodelike.sikemux.core.normalized
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme
import okhttp3.OkHttpClient

@Composable
fun ShareChatScreen(
    shareId: String,
    key: String?,
    tokenProvider: suspend (fresh: Boolean) -> String? = { null },
    onBack: () -> Unit = {},
    onOpenUrl: (String) -> Unit = {},
    onSaveImage: ((ImageBitmap, String) -> Unit)? = null,
    onShareImage: ((ImageBitmap, String) -> Unit)? = null,
    httpClient: OkHttpClient = remember { OkHttpClient() },
    apiUrl: String = AppConfig.apiUrl,
    modifier: Modifier = Modifier,
    chatDetail: ChatDetailStore? = null,
    unregisteredProblem: String? = null,
) {
    if (unregisteredProblem != null) {
        InvalidShareLinkScreen(onBack = onBack, modifier = modifier, icon = PhoneIcons.User, text = unregisteredProblem)
        return
    }
    val link = remember(shareId, key) { SharedChatLink.parse(shareId, key) }
    if (link == null) {
        InvalidShareLinkScreen(onBack = onBack, modifier = modifier)
        return
    }
    WatchingShareScreen(
        link = link,
        tokenProvider = tokenProvider,
        onBack = onBack,
        onOpenUrl = onOpenUrl,
        onSaveImage = onSaveImage,
        onShareImage = onShareImage,
        httpClient = httpClient,
        apiUrl = apiUrl,
        modifier = modifier,
        chatDetail = chatDetail,
    )
}

@Composable
private fun InvalidShareLinkScreen(
    onBack: () -> Unit,
    modifier: Modifier = Modifier,
    icon: ImageVector = PhoneIcons.Unlink,
    text: String = "This link is incomplete. Copy the whole link.",
) {
    val palette = SikemuxTheme.palette
    Column(
        modifier =
            modifier
                .fillMaxSize()
                .background(palette.ground)
                .statusBarsPadding()
                .navigationBarsPadding(),
    ) {
        ShareHeaderBar(provider = "agent", title = "Shared chat", onBack = onBack)
        Hairline(color = palette.border.copy(alpha = 0.7f))
        ShareProblemView(icon = icon, text = text, modifier = Modifier.weight(1f))
    }
}

@Composable
private fun WatchingShareScreen(
    link: SharedChatLink,
    tokenProvider: suspend (fresh: Boolean) -> String?,
    onBack: () -> Unit,
    onOpenUrl: (String) -> Unit,
    onSaveImage: ((ImageBitmap, String) -> Unit)?,
    onShareImage: ((ImageBitmap, String) -> Unit)?,
    httpClient: OkHttpClient,
    apiUrl: String,
    modifier: Modifier = Modifier,
    chatDetail: ChatDetailStore? = null,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val scope = rememberCoroutineScope()
    val detail = (chatDetail?.detail?.collectAsState()?.value ?: ChatDetail.QUIET).normalized()
    val session =
        remember(link.id, link.key) {
            ShareSession(
                link = link,
                tokenProvider = tokenProvider,
                scope = scope,
                httpClient = httpClient,
                apiUrl = apiUrl,
            )
        }
    val state by session.state.collectAsState()
    val openedAtMs = remember(link.id) { System.currentTimeMillis() }
    var viewerPicture by remember { mutableStateOf<ViewerPicture?>(null) }
    var liveOpen by remember(session) { mutableStateOf(false) }
    var openSubagent by remember(session) { mutableStateOf<String?>(null) }
    LaunchedEffect(state.rows.running, detail) { liveOpen = false }

    DisposableEffect(session) {
        session.start()
        onDispose { session.close() }
    }

    val problem = remember(state.status, state.endedBecause) { resolveShareProblem(state) }
    val footerText =
        remember(state.status, state.hostOnline, state.expiresAtMs, problem) { resolveFooter(state, problem) }
    val doing = ChatWords.doing(state.rows.head.activity)
    val live =
        remember(state.rows, state.status, detail, liveOpen) {
            if (state.status != ShareStatus.Live) return@remember null
            ChatDetailFolding.liveLine(state.rows, detail, doing, openedAtMs, liveOpen)
        }
    val entries =
        remember(state.rows, state.folds, detail, live) {
            ShownRows.buildEntries(state.rows, state::isFoldOpen, detail, live)
        }

    val rowContext =
        TranscriptRowContext(
            core = null,
            agentId = null,
            provider = state.provider,
            chief = false,
            detail = detail,
            crew = TranscriptCrew.Empty,
            finding = null,
            subagentRows = state.rows.subagentRows,
            subagentLookup = { findSubagentCard(state.rows, it) },
            leftOutRestored = emptyMap(),
            watchedParts = emptySet(),
            isFoldOpen = state::isFoldOpen,
            setFold = session::setFold,
            markWatched = { _, _ -> },
            loadToolDetail = { id, _ -> session.toolDetail(id) },
            fileCache = null,
        )

    val callbacks =
        remember(session, onOpenUrl, detail) {
            val teamDefaultOpen = detail == ChatDetail.FULL
            MessageRowCallbacks(
                onToggleLive = { liveOpen = !liveOpen },
                onOpenSubagent = { openSubagent = it },
                onToggleWork = {
                    val key = FoldKeys.work(it)
                    session.setFold(key, !session.state.value.isFoldOpen(key, false))
                },
                onToggleTeam = {
                    val key = FoldKeys.team(it)
                    session.setFold(key, !session.state.value.isFoldOpen(key, teamDefaultOpen))
                    session.setFold(FoldKeys.teamAll(it), false)
                },
                onShowTeamAll = { session.setFold(FoldKeys.teamAll(it), true) },
                onOpenUrl = onOpenUrl,
                onOpenImage = { img, name -> viewerPicture = ViewerPicture(name = name, image = img) },
            )
        }

    Column(
        modifier =
            modifier
                .fillMaxSize()
                .background(palette.ground)
                .statusBarsPadding()
                .navigationBarsPadding(),
    ) {
        ShareHeaderBar(provider = state.provider, title = state.title, onBack = onBack)
        Hairline(color = palette.border.copy(alpha = 0.7f))

        Box(modifier = Modifier.weight(1f).fillMaxWidth()) {
            when {
                state.rows.messages.isEmpty() && problem != null ->
                    ShareProblemView(icon = problem.first, text = problem.second)
                state.rows.messages.isEmpty() ->
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier.align(Alignment.Center),
                    ) {
                        CircularProgressIndicator(
                            color = palette.accent,
                            strokeWidth = 2.dp,
                            modifier = Modifier.size(16.dp),
                        )
                        Text(text = "Opening the shared chat…", style = typography.meta, color = palette.tertiary)
                    }
                else ->
                    TranscriptList(
                        entries = entries,
                        running = state.rows.running,
                        hasEarlier = state.hasEarlier,
                        earlier = state.earlier,
                        earlierLost = state.rows.head.earlierLost,
                        revealRowId = null,
                        onRevealed = {},
                        onLoadEarlier = session::loadEarlier,
                        ctx = rowContext,
                        callbacks = callbacks,
                        footer = {
                            Column(modifier = Modifier.fillMaxWidth().padding(bottom = 28.dp)) {
                                state.rows.head.permissions.forEach { ask ->
                                    Text(
                                        text = "Waiting for permission: ${ask.toolCall.title}",
                                        style = typography.ui(13.5f),
                                        color = palette.tertiary,
                                        modifier = Modifier.padding(top = 10.dp),
                                    )
                                }
                                if (state.status == ShareStatus.Live && live == null && doing != null) {
                                    ActivityStatusLine(doing = doing, sinceMs = openedAtMs)
                                }
                                state.rows.head.error?.let { err ->
                                    Text(
                                        text = err,
                                        style = typography.ui(13.5f),
                                        color = palette.danger,
                                        modifier = Modifier.padding(top = 10.dp),
                                    )
                                }
                            }
                        },
                    )
            }
        }

        val barShape = RoundedCornerShape(16.dp)
        Row(
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            verticalAlignment = Alignment.CenterVertically,
            modifier =
                Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 10.dp, vertical = 8.dp)
                    .clip(barShape)
                    .background(palette.composer)
                    .border(1.dp, palette.border, barShape)
                    .padding(14.dp),
        ) {
            BrandMark(vector = PhoneIcons.Eye, size = 17.dp, tint = palette.inkDim)
            Text(
                text = footerText,
                style = typography.ui(13.5f),
                color = palette.inkDim,
                modifier = Modifier.weight(1f),
            )
        }
    }

    openSubagent?.let { id ->
        SubagentChat(id, state.rows, rowContext, callbacks, onClose = { openSubagent = null })
    }
    viewerPicture?.let { pic ->
        ImageViewerDialog(
            picture = pic,
            onDismiss = { viewerPicture = null },
            onSave = onSaveImage,
            onShare = onShareImage,
        )
    }
}

@Composable
private fun ShareHeaderBar(
    provider: String,
    title: String,
    onBack: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().padding(horizontal = 6.dp, vertical = 4.dp),
    ) {
        IconActionButton(onClick = onBack, contentDescription = "Back", tint = palette.ink) {
            BrandMark(vector = PhoneIcons.Back, size = 18.dp)
        }
        AgentMarkIcon(provider = provider, chief = false, sizeDp = 17f)
        Text(
            text = title,
            style = typography.ui(16f, FontWeight.SemiBold),
            color = palette.ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
    }
}

@Composable
private fun ShareProblemView(
    icon: ImageVector,
    text: String,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(12.dp, Alignment.CenterVertically),
        modifier = modifier.fillMaxSize().padding(horizontal = 28.dp),
    ) {
        BrandMark(vector = icon, size = 24.dp, tint = palette.inkDim)
        Text(text = text, style = typography.meta, color = palette.tertiary, textAlign = TextAlign.Center)
    }
}

private fun resolveShareProblem(state: ShareSessionState): Pair<ImageVector, String>? =
    when (state.status) {
        ShareStatus.Ended ->
            if (state.endedBecause == ShareEndReason.Expired) {
                PhoneIcons.Hourglass to "This share has expired."
            } else {
                PhoneIcons.Stop to "Sharing this chat has stopped."
            }
        ShareStatus.Missing -> PhoneIcons.Power to "This chat is not running on its host right now."
        ShareStatus.NotFound -> PhoneIcons.Unlink to "No chat is shared at this link."
        ShareStatus.SignedOut -> PhoneIcons.User to "Sign in to Sikemux to watch shared chats."
        ShareStatus.Unreadable ->
            PhoneIcons.Unlink to "This link does not open the chat it points at. Check that the whole link was copied."
        ShareStatus.Connecting, ShareStatus.Live -> null
    }

private fun resolveFooter(
    state: ShareSessionState,
    problem: Pair<ImageVector, String>?,
): String {
    if (problem != null) return problem.second
    if (!state.hostOnline) return "Read-only · the sharer is offline"
    val ends = state.expiresAtMs ?: return "Read-only"
    val mins = ((ends - System.currentTimeMillis()) / 60_000L).coerceAtLeast(1L)
    val left =
        when {
            mins < 60L -> "${mins}m"
            mins < 24L * 60L -> "${mins / 60L}h"
            else -> "${mins / (24L * 60L)}d"
        }
    return "Read-only · link ends in $left"
}
