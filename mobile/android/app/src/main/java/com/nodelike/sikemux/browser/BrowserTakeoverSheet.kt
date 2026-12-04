package com.nodelike.sikemux.browser

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.detectTransformGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.nodelike.sikemux.core.BrowserStreamInput
import com.nodelike.sikemux.core.CallTab
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import kotlinx.coroutines.delay

@Composable
fun BrowserTakeoverSheet(
    hub: Hub,
    core: String,
    tab: CallTab,
    askerName: String,
    onClose: () -> Unit,
    onHandBackDone: () -> Unit,
) {
    val scope = rememberCoroutineScope()
    val controller =
        remember(hub, core, tab.tabId, tab.agentId) {
            BrowserStreamController(
                hub = hub,
                core = core,
                tabId = tab.tabId,
                agentId = tab.agentId,
                tier = BrowserStreamTier.Interactive,
                scope = scope,
            )
        }
    DisposableEffect(controller) {
        controller.start()
        onDispose { controller.stop(notifyHandback = false) }
    }
    val streamState by controller.state.collectAsStateWithLifecycle()
    val live = streamState as? BrowserStreamState.Live
    var scrollMode by remember { mutableStateOf(false) }
    var keyboardOpen by remember { mutableStateOf(false) }
    var zoomScale by remember { mutableFloatStateOf(1f) }
    var panOffset by remember { mutableStateOf(Offset.Zero) }
    var tapIndicator by remember { mutableStateOf<Offset?>(null) }

    LaunchedEffect(tapIndicator) {
        if (tapIndicator != null) {
            delay(TAP_FLASH_MS)
            tapIndicator = null
        }
    }

    Dialog(
        onDismissRequest = {
            controller.stop(notifyHandback = false)
            onClose()
        },
        properties =
            DialogProperties(
                usePlatformDefaultWidth = false,
                decorFitsSystemWindows = false,
            ),
    ) {
        val palette = SikemuxTheme.palette
        Column(
            modifier =
                Modifier
                    .fillMaxSize()
                    .background(palette.ground)
                    .statusBarsPadding()
                    .navigationBarsPadding()
                    .imePadding(),
        ) {
            TakeoverTopBar(
                url = live?.frame?.url?.ifBlank { tab.url } ?: tab.url,
                title = live?.frame?.title.orEmpty(),
                isLive = live != null,
                canGoBack = live?.frame?.canGoBack == true,
                canGoForward = live?.frame?.canGoForward == true,
                onBack = { controller.sendInput(BrowserStreamInput.Back) },
                onForward = { controller.sendInput(BrowserStreamInput.Forward) },
                onReload = { controller.sendInput(BrowserStreamInput.Reload) },
                onClose = {
                    controller.stop(notifyHandback = false)
                    onClose()
                },
            )
            if (live?.frame?.loading == true || live?.inputPending == true) {
                LinearProgressIndicator(
                    color = palette.accent,
                    trackColor = palette.sunken,
                    modifier = Modifier.fillMaxWidth().height(2.dp),
                )
            } else {
                Hairline()
            }
            TakeoverViewport(
                state = streamState,
                scrollMode = scrollMode,
                zoomScale = zoomScale,
                panOffset = panOffset,
                tapIndicator = tapIndicator,
                onTransform = { scale, pan ->
                    zoomScale = scale
                    panOffset = pan
                },
                onTapViewport = { screenPos, vx, vy, clicks ->
                    tapIndicator = screenPos
                    Haptics.select()
                    controller.sendInput(BrowserStreamInput.Tap(x = vx, y = vy, clicks = clicks.toLong()))
                },
                onScrollViewport = { vx, vy, dx, dy ->
                    controller.sendInput(BrowserStreamInput.Scroll(x = vx, y = vy, deltaX = dx, deltaY = dy))
                },
                modifier = Modifier.weight(1f).fillMaxWidth(),
            )
            AnimatedVisibility(visible = keyboardOpen) {
                BrowserKeyboardBar(
                    onSendText = { text -> controller.sendInput(BrowserStreamInput.Text(text)) },
                    onSendKey = { key -> controller.sendInput(BrowserStreamInput.Key(key)) },
                )
            }
            TakeoverBottomBar(
                askerName = askerName,
                scrollMode = scrollMode,
                keyboardOpen = keyboardOpen,
                zoomed = zoomScale > 1.05f,
                onToggleScroll = {
                    Haptics.select()
                    scrollMode = !scrollMode
                },
                onToggleKeyboard = {
                    Haptics.select()
                    keyboardOpen = !keyboardOpen
                },
                onResetZoom = {
                    zoomScale = 1f
                    panOffset = Offset.Zero
                },
                onHandBackDone = {
                    Haptics.askApprove()
                    controller.stop(notifyHandback = true)
                    onHandBackDone()
                },
            )
        }
    }
}

@Composable
private fun TakeoverViewport(
    state: BrowserStreamState,
    scrollMode: Boolean,
    zoomScale: Float,
    panOffset: Offset,
    tapIndicator: Offset?,
    onTransform: (Float, Offset) -> Unit,
    onTapViewport: (Offset, Double, Double, Int) -> Unit,
    onScrollViewport: (Double, Double, Double, Double) -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    var boxSize by remember { mutableStateOf(IntSize.Zero) }
    val live = state as? BrowserStreamState.Live

    Box(
        contentAlignment = Alignment.Center,
        modifier =
            modifier
                .background(palette.sunken)
                .onSizeChanged { boxSize = it }
                .pointerInput(live?.frame?.streamId, zoomScale, panOffset, scrollMode) {
                    detectTapGestures(
                        onTap = { pos ->
                            mapScreenToViewport(pos, boxSize, live?.frame, zoomScale, panOffset)
                                ?.let { (vx, vy) -> onTapViewport(pos, vx, vy, 1) }
                        },
                        onDoubleTap = { pos ->
                            mapScreenToViewport(pos, boxSize, live?.frame, zoomScale, panOffset)
                                ?.let { (vx, vy) -> onTapViewport(pos, vx, vy, 2) }
                        },
                    )
                }.pointerInput(live?.frame?.streamId, scrollMode, zoomScale, panOffset) {
                    if (scrollMode) {
                        detectDragGestures { change, dragAmount ->
                            change.consume()
                            val point =
                                mapScreenToViewport(change.position, boxSize, live?.frame, zoomScale, panOffset)
                                    ?: return@detectDragGestures
                            onScrollViewport(
                                point.first,
                                point.second,
                                -dragAmount.x.toDouble() * 1.4,
                                -dragAmount.y.toDouble() * 1.4,
                            )
                        }
                    } else {
                        detectTransformGestures { centroid, pan, zoom, _ ->
                            val nextScale = (zoomScale * zoom).coerceIn(1f, 3f)
                            if (nextScale > 1.02f || zoom != 1f) {
                                val nextPan = if (nextScale <= 1.02f) Offset.Zero else panOffset + pan
                                onTransform(nextScale, nextPan)
                            } else if (pan != Offset.Zero) {
                                val point =
                                    mapScreenToViewport(centroid, boxSize, live?.frame, zoomScale, panOffset)
                                        ?: return@detectTransformGestures
                                onScrollViewport(
                                    point.first,
                                    point.second,
                                    -pan.x.toDouble() * 1.4,
                                    -pan.y.toDouble() * 1.4,
                                )
                            }
                        }
                    }
                },
    ) {
        TakeoverViewportContent(
            state = state,
            zoomScale = zoomScale,
            panOffset = panOffset,
            tapIndicator = tapIndicator,
        )
    }
}

@Composable
private fun TakeoverViewportContent(
    state: BrowserStreamState,
    zoomScale: Float,
    panOffset: Offset,
    tapIndicator: Offset?,
) {
    val palette = SikemuxTheme.palette
    when (state) {
        is BrowserStreamState.Live -> {
            state.frame.bitmap?.let { bitmap ->
                Image(
                    bitmap = bitmap,
                    contentDescription = state.frame.title.ifBlank { "Live browser viewport" },
                    contentScale = ContentScale.Fit,
                    modifier =
                        Modifier
                            .fillMaxSize()
                            .graphicsLayer {
                                scaleX = zoomScale
                                scaleY = zoomScale
                                translationX = panOffset.x
                                translationY = panOffset.y
                            },
                )
            }
            tapIndicator?.let { pos ->
                Canvas(modifier = Modifier.fillMaxSize()) {
                    drawCircle(color = palette.accent.copy(alpha = 0.25f), radius = 22.dp.toPx(), center = pos)
                    drawCircle(
                        color = palette.accent,
                        radius = 22.dp.toPx(),
                        center = pos,
                        style = Stroke(2.dp.toPx()),
                    )
                }
            }
        }
        is BrowserStreamState.Unavailable -> {
            Text(
                text = state.reason,
                style = SikemuxTheme.typography.body,
                color = palette.secondary,
                modifier = Modifier.padding(SikemuxSpace.s5),
            )
        }
        BrowserStreamState.Idle, BrowserStreamState.Connecting -> {
            Column(
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
            ) {
                CircularProgressIndicator(
                    color = palette.accent,
                    strokeWidth = 2.dp,
                    modifier = Modifier.size(22.dp),
                )
                Text(
                    text = "Opening live browser tab…",
                    style = SikemuxTheme.typography.meta,
                    color = palette.tertiary,
                )
            }
        }
    }
}

private fun mapScreenToViewport(
    screenOffset: Offset,
    boxSize: IntSize,
    frame: BrowserFrameData?,
    zoomScale: Float,
    panOffset: Offset,
): Pair<Double, Double>? {
    if (frame == null || boxSize.width <= 0 || boxSize.height <= 0) return null
    val bw = boxSize.width.toFloat()
    val bh = boxSize.height.toFloat()
    val fw = frame.viewportWidth.toFloat()
    val fh = frame.viewportHeight.toFloat()
    val fitScale = minOf(bw / fw, bh / fh)
    val drawW = fw * fitScale
    val drawH = fh * fitScale
    val originX = (bw - drawW) / 2f
    val originY = (bh - drawH) / 2f
    val cx = bw / 2f
    val cy = bh / 2f
    val unzoomedX = (screenOffset.x - cx - panOffset.x) / zoomScale + cx
    val unzoomedY = (screenOffset.y - cy - panOffset.y) / zoomScale + cy
    val vx = ((unzoomedX - originX) / drawW * fw).coerceIn(0f, fw).toDouble()
    val vy = ((unzoomedY - originY) / drawH * fh).coerceIn(0f, fh).toDouble()
    return vx to vy
}

private const val TAP_FLASH_MS = 380L
