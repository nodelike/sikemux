package com.nodelike.sikemux.browser

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.detectTransformGestures
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.BrowserStreamInput
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import kotlinx.coroutines.delay
import kotlin.math.roundToInt

@Composable
internal fun BrowserLiveViewport(
    frame: BrowserFrameData,
    bitmap: ImageBitmap,
    send: (BrowserStreamInput) -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    var box by remember { mutableStateOf(IntSize.Zero) }
    var zoom by remember { mutableFloatStateOf(1f) }
    var origin by remember { mutableStateOf<Offset?>(null) }
    var flash by remember { mutableStateOf<Offset?>(null) }
    val page = Page(frame.viewportWidth.toFloat(), frame.viewportHeight.toFloat(), box)
    val latestPage by rememberUpdatedState(page)
    val latestSend by rememberUpdatedState(send)

    LaunchedEffect(flash) {
        if (flash != null) {
            delay(TAP_FLASH_MS)
            flash = null
        }
    }

    Box(
        modifier =
            modifier
                .background(palette.sunken)
                .onSizeChanged { box = it }
                .pointerInput(Unit) {
                    detectTapGestures(
                        onTap = { pos ->
                            flash = pos
                            Haptics.select()
                            latestPage.toPage(pos, zoom, latestPage.start(origin, zoom))?.let { (x, y) ->
                                latestSend(BrowserStreamInput.Tap(x = x, y = y, clicks = 1L))
                            }
                        },
                        onDoubleTap = { pos ->
                            latestPage.toPage(pos, zoom, latestPage.start(origin, zoom))?.let { (x, y) ->
                                latestSend(BrowserStreamInput.Tap(x = x, y = y, clicks = 2L))
                            }
                        },
                    )
                }.pointerInput(Unit) {
                    detectTransformGestures { centroid, pan, gestureZoom, _ ->
                        val now = latestPage
                        if (!now.ready) return@detectTransformGestures
                        val nextZoom = (zoom * gestureZoom).coerceIn(now.minZoom, MAX_ZOOM)
                        val ratio = now.scale(nextZoom) / now.scale(zoom)
                        val from = now.start(origin, zoom)
                        var next = centroid - (centroid - from) * ratio
                        val content = now.content(nextZoom)
                        val panX = if (content.width > now.box.width) pan.x else 0f
                        val panY = if (content.height > now.box.height) pan.y else 0f
                        next += Offset(panX, panY)
                        if (gestureZoom == 1f && panY == 0f && pan.y != 0f) {
                            now.toPage(centroid, zoom, from)?.let { (x, y) ->
                                latestSend(
                                    BrowserStreamInput.Scroll(
                                        x = x,
                                        y = y,
                                        deltaX = 0.0,
                                        deltaY = (-pan.y / now.scale(zoom)).toDouble(),
                                    ),
                                )
                            }
                        }
                        zoom = nextZoom
                        origin = now.clamp(next, nextZoom)
                    }
                },
    ) {
        if (page.ready) {
            val shown = page.clamp(page.start(origin, zoom), zoom)
            val content = page.content(zoom)
            Canvas(modifier = Modifier.fillMaxSize()) {
                drawImage(
                    image = bitmap,
                    dstOffset = IntOffset(shown.x.roundToInt(), shown.y.roundToInt()),
                    dstSize = IntSize(content.width.roundToInt(), content.height.roundToInt()),
                    filterQuality = FilterQuality.Medium,
                )
                flash?.let { pos ->
                    drawCircle(color = palette.accent.copy(alpha = 0.25f), radius = 22.dp.toPx(), center = pos)
                    drawCircle(color = palette.accent, radius = 22.dp.toPx(), center = pos, style = Stroke(2.dp.toPx()))
                }
            }
        }
    }
}

private data class Page(
    val width: Float,
    val height: Float,
    val box: IntSize,
) {
    val ready get() = width > 0f && height > 0f && box.width > 0 && box.height > 0

    private val fillHeight get() = box.height / height

    val minZoom get() = minOf(1f, minOf(box.width / width, box.height / height) / fillHeight)

    fun scale(zoom: Float) = fillHeight * zoom

    fun content(zoom: Float) = Size(width * scale(zoom), height * scale(zoom))

    fun start(
        origin: Offset?,
        zoom: Float,
    ) = origin ?: Offset((box.width - content(zoom).width) / 2f, 0f)

    fun clamp(
        origin: Offset,
        zoom: Float,
    ): Offset {
        val content = content(zoom)
        return Offset(
            axis(origin.x, content.width, box.width.toFloat()),
            axis(origin.y, content.height, box.height.toFloat()),
        )
    }

    fun toPage(
        point: Offset,
        zoom: Float,
        origin: Offset,
    ): Pair<Double, Double>? {
        if (!ready) return null
        val shown = clamp(origin, zoom)
        val s = scale(zoom)
        val x = ((point.x - shown.x) / s).coerceIn(0f, width)
        val y = ((point.y - shown.y) / s).coerceIn(0f, height)
        return x.toDouble() to y.toDouble()
    }

    private fun axis(
        at: Float,
        content: Float,
        room: Float,
    ) = if (content <= room) (room - content) / 2f else at.coerceIn(room - content, 0f)
}

private const val MAX_ZOOM = 3f
private const val TAP_FLASH_MS = 380L
