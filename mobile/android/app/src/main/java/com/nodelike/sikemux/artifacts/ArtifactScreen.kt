package com.nodelike.sikemux.artifacts

import android.widget.Toast
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.ShimmerText
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlin.math.roundToInt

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
    val live =
        remember(lists, item.key) {
            lists.values.firstNotNullOfOrNull {
                    list ->
                list.items.find { it.key == item.key }
            }
        }
    val shown = live ?: item
    val page by remember(item.key) { store.page(item.core, item.id) }.collectAsStateWithLifecycle()
    val scope = rememberCoroutineScope()
    val reduced = SikemuxTheme.reducedMotion
    var revealed by remember(item.key) { mutableStateOf(false) }
    var sharing by remember { mutableStateOf(false) }
    val revealAlpha =
        animateFloatAsState(
            targetValue = if (revealed) 1f else 0f,
            animationSpec = if (reduced) SikemuxMotion.snappy(true) else tween(SikemuxMotion.DUR_2_MS),
            label = "artifactReveal",
        )
    LaunchedEffect(item.key) { store.open(item.core, item.id, item.versions) }
    LaunchedEffect(page) {
        if (page is ArtifactPage.Ready && !revealed) {
            delay(REVEAL_FALLBACK_MS)
            revealed = true
        }
    }
    val palette = SikemuxTheme.palette
    val density = LocalDensity.current
    var composerOverlayPx by remember(item.key) { mutableIntStateOf(0) }
    val navBottomPx = WindowInsets.navigationBars.getBottom(density)
    val hasFloatingComposer = composerOverlayPx > navBottomPx
    val coveredPx = if (hasFloatingComposer) composerOverlayPx else navBottomPx
    val webBottomClearanceDp =
        with(density) { coveredPx.toDp().value.roundToInt() } +
            if (hasFloatingComposer) ARTIFACT_FOOT_GAP_DP else 0
    Column(
        modifier =
            modifier
                .fillMaxSize()
                .background(palette.ground)
                .statusBarsPadding(),
    ) {
        ArtifactHeader(store, shown, onBack, onShare = { sharing = true })
        Box(modifier = Modifier.weight(1f).fillMaxWidth()) {
            when (val current = page) {
                is ArtifactPage.Ready ->
                    ArtifactWebView(
                        pageId = item.id,
                        page = current,
                        onLoadAsset = { asset, range -> store.serveAsset(item.core, item.id, asset, range) },
                        onShown = { revealed = true },
                        bottomClearanceDp = webBottomClearanceDp,
                        modifier = Modifier.fillMaxSize().graphicsLayer { alpha = revealAlpha.value },
                    )
                is ArtifactPage.Failed ->
                    PageProblem(current.problem) { scope.launch { store.open(item.core, item.id, null) } }
                ArtifactPage.Loading -> Unit
            }
            if (page is ArtifactPage.Loading || (page is ArtifactPage.Ready && !revealed)) {
                ShimmerText(
                    text = ArtifactWords.LOADING_PAGE,
                    style = SikemuxTheme.typography.body,
                    modifier = Modifier.align(Alignment.Center),
                )
            }
            if (hub != null) {
                Box(
                    modifier =
                        Modifier
                            .align(Alignment.BottomCenter)
                            .fillMaxWidth()
                            .onSizeChanged { composerOverlayPx = it.height }
                            .navigationBarsPadding()
                            .imePadding(),
                ) {
                    ArtifactComposerBar(
                        hub = hub,
                        item = shown,
                        desk = (page as? ArtifactPage.Ready)?.desk,
                        onOpenChat = onOpenChat,
                    )
                }
            }
        }
    }
    if (sharing) ArtifactShareSheet(store, shown, onDismiss = { sharing = false })
}

@Composable
private fun ArtifactHeader(
    store: ArtifactStore,
    item: ArtifactItem,
    onBack: () -> Unit,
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
        KeepButton(store, item)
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
private fun KeepButton(
    store: ArtifactStore,
    item: ArtifactItem,
) {
    val context = LocalContext.current
    val palette = SikemuxTheme.palette
    val kept = item.life == ArtifactLife.Kept
    IconActionButton(
        onClick = {
            if (item.shared != null) {
                Toast.makeText(context, ArtifactWords.KEPT_SHARED, Toast.LENGTH_SHORT).show()
                return@IconActionButton
            }
            Haptics.pinToggle(!kept)
            Toast.makeText(
                context,
                if (kept) ArtifactWords.WILL_EXPIRE else ArtifactWords.KEPT,
                Toast.LENGTH_SHORT,
            ).show()
            store.keep(item, !kept) { problem ->
                if (problem == null) return@keep
                Haptics.errorReject()
                val words = if (kept) ArtifactWords.COULD_NOT_LET_GO else ArtifactWords.COULD_NOT_KEEP
                Toast.makeText(context, words, Toast.LENGTH_SHORT).show()
            }
        },
        contentDescription = ArtifactWords.keepTitle(item.life, System.currentTimeMillis()),
        tint = if (kept || item.shared != null) palette.accent else palette.secondary,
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
private const val ARTIFACT_FOOT_GAP_DP = 12
