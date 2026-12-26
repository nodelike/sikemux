package com.nodelike.sikemux.artifacts

import android.widget.Toast
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.material3.Icon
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
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.PageVersions
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.ShimmerText
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.emptyFlow
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch

@Composable
fun ArtifactScreen(
    store: ArtifactStore,
    item: ArtifactItem,
    onBack: () -> Unit,
    modifier: Modifier = Modifier,
    hub: Hub? = null,
    onOpenChat: ((core: String, agentId: String) -> Unit)? = null,
) {
    val lists by store.lists.collectAsStateWithLifecycle()
    val byId by store.byId.collectAsStateWithLifecycle()
    var activeId by remember(item.key) { mutableStateOf(item.id) }
    var versionHistory by remember(item.key) { mutableStateOf<PageVersions?>(null) }
    var pickingVersions by remember(item.key) { mutableStateOf(false) }
    var loadingVersions by remember(item.key) { mutableStateOf(false) }
    var versionsProblem by remember(item.key) { mutableStateOf<String?>(null) }

    val activeKey = "${item.core}/$activeId"
    val shown =
        remember(byId, lists, activeKey, activeId, item, versionHistory) {
            resolveShownItem(byId, lists, activeKey, activeId, item, versionHistory)
        }
    val standing =
        remember(activeId, shown, versionHistory) {
            ArtifactVersionStanding.resolve(activeId, shown, versionHistory)
        }
    val page by remember(activeKey) { store.page(item.core, activeId) }.collectAsStateWithLifecycle()
    val scope = rememberCoroutineScope()
    val reduced = SikemuxTheme.reducedMotion
    var revealed by remember(activeKey) { mutableStateOf(false) }
    var sharing by remember { mutableStateOf(false) }
    val revealAlpha =
        animateFloatAsState(
            targetValue = if (revealed) 1f else 0f,
            animationSpec = if (reduced) SikemuxMotion.snappy(true) else tween(SikemuxMotion.DUR_2_MS),
            label = "artifactReveal",
        )
    val connected by remember(hub, item.core) {
        (hub?.snapshots ?: emptyFlow()).map { it[item.core]?.isOpen == true }.distinctUntilChanged()
    }.collectAsStateWithLifecycle(hub?.snapshots?.value?.get(item.core)?.isOpen == true)
    LaunchedEffect(activeKey, connected) { store.open(item.core, activeId) }
    LaunchedEffect(page) {
        if (page is ArtifactPage.Ready && !revealed) {
            delay(REVEAL_FALLBACK_MS)
            revealed = true
        }
    }

    val loadVersions: () -> Unit = {
        val targetId = activeId
        loadingVersions = true
        versionsProblem = null
        scope.launch {
            store.versions(item.core, targetId)
                .onSuccess { fetched ->
                    versionHistory = fetched
                    loadingVersions = false
                }.onFailure { error ->
                    loadingVersions = false
                    versionsProblem = problemOf(error)
                }
        }
    }

    val switchVersion: (String) -> Unit = { targetId ->
        if (targetId.isNotBlank() && targetId != activeId) {
            activeId = targetId
        }
    }

    val palette = SikemuxTheme.palette
    Column(
        modifier =
            modifier
                .fillMaxSize()
                .background(palette.ground)
                .statusBarsPadding()
                .navigationBarsPadding()
                .imePadding(),
    ) {
        ArtifactHeader(
            store = store,
            item = shown,
            standing = standing,
            onBack = onBack,
            onVersions = {
                pickingVersions = true
                loadVersions()
            },
            onShare = { sharing = true },
        )
        Hairline(color = palette.border.copy(alpha = 0.7f))
        if (standing.older) {
            ArtifactOlderVersionBar(
                standing = standing,
                onReturnToLatest = { switchVersion(standing.latestId) },
            )
        }
        ArtifactPageBody(
            store = store,
            core = item.core,
            activeId = activeId,
            page = page,
            revealed = revealed,
            revealAlpha = revealAlpha.value,
            onShown = { revealed = true },
            onRetry = { scope.launch { store.open(item.core, activeId) } },
            modifier = Modifier.weight(1f).fillMaxWidth(),
        )
        if (hub != null) {
            ArtifactComposerBar(
                hub = hub,
                item = shown,
                desk = (page as? ArtifactPage.Ready)?.desk,
                onOpenChat = onOpenChat,
                olderVersion = standing.version.takeIf { standing.older },
            )
        }
    }
    ArtifactOverlays(
        store = store,
        shown = shown,
        activeId = activeId,
        sharing = sharing,
        pickingVersions = pickingVersions,
        versionHistory = versionHistory,
        loadingVersions = loadingVersions,
        versionsProblem = versionsProblem,
        onDismissShare = { sharing = false },
        onRetryVersions = loadVersions,
        onPickVersion = { pickedId ->
            pickingVersions = false
            switchVersion(pickedId)
        },
        onDismissVersions = { pickingVersions = false },
    )
}

@Composable
private fun ArtifactPageBody(
    store: ArtifactStore,
    core: String,
    activeId: String,
    page: ArtifactPage,
    revealed: Boolean,
    revealAlpha: Float,
    onShown: () -> Unit,
    onRetry: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Box(modifier = modifier) {
        when (page) {
            is ArtifactPage.Ready ->
                ArtifactWebView(
                    pageId = activeId,
                    page = page,
                    onLoadAsset = { asset, range -> store.serveAsset(core, activeId, page.shownAt, asset, range) },
                    onShown = onShown,
                    modifier = Modifier.fillMaxSize().graphicsLayer { alpha = revealAlpha },
                )
            is ArtifactPage.Failed -> PageProblem(page.problem, onRetry)
            ArtifactPage.Loading -> Unit
        }
        if (page is ArtifactPage.Loading || (page is ArtifactPage.Ready && !revealed)) {
            ShimmerText(
                text = ArtifactWords.LOADING_PAGE,
                style = SikemuxTheme.typography.body,
                modifier = Modifier.align(Alignment.Center),
            )
        }
    }
}

@Composable
private fun ArtifactOverlays(
    store: ArtifactStore,
    shown: ArtifactItem,
    activeId: String,
    sharing: Boolean,
    pickingVersions: Boolean,
    versionHistory: PageVersions?,
    loadingVersions: Boolean,
    versionsProblem: String?,
    onDismissShare: () -> Unit,
    onRetryVersions: () -> Unit,
    onPickVersion: (String) -> Unit,
    onDismissVersions: () -> Unit,
) {
    if (sharing) ArtifactShareSheet(store, shown, onDismiss = onDismissShare)
    if (pickingVersions) {
        ArtifactVersionsSheet(
            title = shown.title.ifBlank { ArtifactWords.ARTIFACT },
            activeId = activeId,
            history = versionHistory,
            loading = loadingVersions,
            problem = versionsProblem,
            onRetry = onRetryVersions,
            onPick = { picked -> onPickVersion(picked.id) },
            onDismiss = onDismissVersions,
        )
    }
}

private fun resolveShownItem(
    byId: Map<String, ArtifactItem>,
    lists: Map<ArtifactListKey, ArtifactList>,
    activeKey: String,
    activeId: String,
    initial: ArtifactItem,
    history: PageVersions?,
): ArtifactItem {
    byId[activeKey]?.let { return it }
    lists.values.firstNotNullOfOrNull { list -> list.items.find { it.key == activeKey } }?.let { return it }
    if (activeId == initial.id) return initial
    val entry = history?.versions?.firstOrNull { it.id == activeId }
    return initial.copy(
        id = activeId,
        title = entry?.title?.takeIf { it.isNotBlank() } ?: initial.title,
        agent = entry?.agent?.takeIf { it.isNotBlank() } ?: initial.agent,
        agentId = entry?.agentId?.takeIf { it.isNotBlank() } ?: initial.agentId,
        shownAtMs = entry?.createdAt ?: initial.shownAtMs,
        version = entry?.version ?: 0L,
        versions = maxOf(initial.versions, history?.versions?.size?.toLong() ?: 0L),
        latestId = history?.latestId?.takeIf { it.isNotBlank() } ?: initial.latestId ?: initial.id,
        pinned = entry?.pinned == true,
        shared = null,
    )
}

@Composable
private fun ArtifactHeader(
    store: ArtifactStore,
    item: ArtifactItem,
    standing: ArtifactVersionStanding,
    onBack: () -> Unit,
    onVersions: () -> Unit,
    onShare: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1),
        modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp).padding(horizontal = 6.dp),
    ) {
        IconActionButton(onClick = onBack, contentDescription = ArtifactWords.BACK, tint = palette.ink) {
            BrandMark(vector = PhoneIcons.Back, size = 18.dp)
        }
        Text(
            text = item.title.ifBlank { ArtifactWords.ARTIFACT },
            style = typography.ui(16f, FontWeight.SemiBold),
            color = palette.ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        if (standing.showChip) {
            ArtifactVersionChip(standing = standing, onClick = onVersions)
        }
        PinButton(store, item)
        IconActionButton(
            onClick = {
                Haptics.tabSwitch()
                onShare()
            },
            contentDescription = ArtifactWords.SHARE,
            tint = if (item.shared != null) palette.accent else palette.secondary,
            icon = { Icon(PhoneIcons.Share, contentDescription = null, modifier = Modifier.size(18.dp)) },
        )
    }
}

@Composable
private fun PinButton(
    store: ArtifactStore,
    item: ArtifactItem,
) {
    val context = LocalContext.current
    val palette = SikemuxTheme.palette
    val pinned = item.pinned
    IconActionButton(
        onClick = {
            Haptics.pinToggle(!pinned)
            Toast.makeText(
                context,
                if (pinned) ArtifactWords.UNPINNED else ArtifactWords.PINNED,
                Toast.LENGTH_SHORT,
            ).show()
            store.pin(item, !pinned) { problem ->
                if (problem == null) return@pin
                Haptics.errorReject()
                val words = if (pinned) ArtifactWords.COULD_NOT_UNPIN else ArtifactWords.COULD_NOT_PIN
                Toast.makeText(context, words, Toast.LENGTH_SHORT).show()
            }
        },
        contentDescription = if (pinned) ArtifactWords.UNPIN else ArtifactWords.PIN,
        tint = if (pinned) palette.accent else palette.secondary,
        icon = { Icon(PhoneIcons.Pin, contentDescription = null, modifier = Modifier.size(18.dp)) },
    )
}

@Composable
private fun PageProblem(
    problem: String,
    onRetry: () -> Unit,
) {
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3, Alignment.CenterVertically),
        modifier = Modifier.fillMaxSize().padding(SikemuxSpace.s6),
    ) {
        Text(text = problem, style = SikemuxTheme.typography.body, color = SikemuxTheme.palette.secondary)
        ActionButton(title = ArtifactWords.TRY_AGAIN, onClick = {
            Haptics.tabSwitch()
            onRetry()
        })
    }
}

private const val REVEAL_FALLBACK_MS = 2_500L
