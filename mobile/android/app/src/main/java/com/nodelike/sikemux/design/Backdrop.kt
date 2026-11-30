package com.nodelike.sikemux.design

import android.graphics.BitmapShader
import android.graphics.RuntimeShader
import android.graphics.Shader
import android.os.Build
import android.os.SystemClock
import androidx.annotation.RequiresApi
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.ShaderBrush
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.layer.CompositingStrategy
import androidx.compose.ui.graphics.layer.drawLayer
import androidx.compose.ui.graphics.rememberGraphicsLayer
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import java.io.File
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

@Stable
object BackdropPause {
    private var holds by mutableIntStateOf(0)

    val paused: Boolean
        get() = holds > 0

    fun hold(): () -> Unit {
        holds += 1
        val released = AtomicBoolean(false)
        return {
            if (released.compareAndSet(false, true)) {
                holds = max(0, holds - 1)
            }
        }
    }
}

@Composable
fun PauseBackdropEffect(active: Boolean) {
    DisposableEffect(active) {
        val release = if (active) BackdropPause.hold() else null
        onDispose { release?.invoke() }
    }
}

@Immutable
enum class BackdropPattern(val shaderValue: Float) {
    Bayer2(2f),
    Bayer4(4f),
    Bayer8(8f),
    Noise(0f),
}

@Immutable
enum class BackdropCoverage {
    Band,
    Full,
}

@Immutable
data class BackdropLook(
    val strength: Float = 1f,
    val inkDark: Color? = null,
    val inkMiddle: Color? = null,
    val inkLight: Color? = null,
    val hasCustomInks: Boolean = false,
    val ownColours: Boolean = false,
    val pattern: BackdropPattern = BackdropPattern.Bayer8,
    val dotSize: Float = 2f,
    val contrast: Float = 0f,
    val brightness: Float = 0f,
    val glow: Float = 0.4f,
    val glowSize: Float = 0.4f,
    val coverage: BackdropCoverage = BackdropCoverage.Band,
) {
    companion object {
        val Standard = BackdropLook()
    }
}

private object BackdropClock {
    val originMs = SystemClock.elapsedRealtime()
    const val TICK_MS = 80L
    const val SPEED = 0.5f
    const val STILL_AT = 2.5f
    const val GRAIN_OPACITY = 0.85f
    const val PICTURE_OPACITY = 0.6f
    const val PICTURE_BAND = 0.6f
    const val GRAIN_BAND = 0.5f
}

@Composable
fun PaneBackdrop(
    modifier: Modifier = Modifier,
    imagePath: String? = null,
    look: BackdropLook = BackdropLook.Standard,
) {
    val palette = SikemuxTheme.palette
    val reducedMotion = SikemuxTheme.reducedMotion
    var picture by remember { mutableStateOf<BakedPicture?>(null) }

    LaunchedEffect(imagePath, look.glowSize) {
        if (imagePath == null) {
            picture = null
            return@LaunchedEffect
        }
        val current = picture
        if (current != null && current.path == imagePath && current.glowSize == look.glowSize) {
            return@LaunchedEffect
        }
        picture =
            withContext(Dispatchers.Default) {
                PictureBake.atlas(File(imagePath), look.glowSize)
            }
    }

    var revealed by remember(imagePath) { mutableStateOf(reducedMotion) }
    LaunchedEffect(imagePath, picture != null) {
        if (imagePath == null || picture != null) {
            revealed = true
        }
    }
    val revealAlphaState =
        animateFloatAsState(
            targetValue = if (revealed) 1f else 0f,
            animationSpec = if (reducedMotion) SikemuxMotion.snappy(true) else tween(durationMillis = 400),
            label = "backdropReveal",
        )

    val bandFraction =
        when {
            picture == null -> BackdropClock.GRAIN_BAND
            look.coverage == BackdropCoverage.Full -> 1f
            else -> BackdropClock.PICTURE_BAND
        }

    Box(modifier = modifier.fillMaxWidth().fillMaxHeight(bandFraction)) {
        val activePicture = picture
        if (activePicture != null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            PictureShaderLayer(
                picture = activePicture,
                look = look,
                palette = palette,
                modifier =
                    Modifier
                        .fillMaxSize()
                        .graphicsLayer { alpha = revealAlphaState.value },
            )
        } else {
            val strengthOpacity = min(BackdropClock.GRAIN_OPACITY * look.strength, 1f)
            GrainBitmapLayer(
                palette = palette,
                reducedMotion = reducedMotion,
                grainAlphaProvider = { strengthOpacity * revealAlphaState.value },
                modifier = Modifier.fillMaxSize(),
            )
        }
    }
}

@Composable
private fun GrainBitmapLayer(
    palette: SikemuxPalette,
    reducedMotion: Boolean,
    grainAlphaProvider: () -> Float,
    modifier: Modifier = Modifier,
) {
    val density = LocalDensity.current.density
    val rasterizer = remember { GrainRasterizer() }
    val resumed = rememberLifecycleResumed()
    val surfaceActive = LocalAnimationsActive.current
    var boxSize by remember { mutableStateOf(IntSize.Zero) }
    var frame by remember { mutableStateOf<ImageBitmap?>(null) }

    val fadeBrush =
        remember(palette.ground) {
            Brush.verticalGradient(
                0f to palette.ground.copy(alpha = 0f),
                0.4f to palette.ground.copy(alpha = 0.55f),
                0.76f to palette.ground.copy(alpha = 0.92f),
                1f to palette.ground,
            )
        }

    val moving = surfaceActive && resumed && !reducedMotion && !BackdropPause.paused
    val dotColor = palette.shaderDot
    var renderedSpec by remember { mutableStateOf<Triple<IntSize, Color, Boolean>?>(null) }

    LaunchedEffect(boxSize, dotColor, moving, reducedMotion) {
        if (boxSize.width <= 0 || boxSize.height <= 0) return@LaunchedEffect
        val widthDp = boxSize.width / density
        val heightDp = boxSize.height / density
        val spec = Triple(boxSize, dotColor, reducedMotion)
        if (renderedSpec != spec || frame == null) {
            val firstTime = if (reducedMotion) BackdropClock.STILL_AT else elapsedShaderTime()
            frame =
                withContext(Dispatchers.Default) {
                    rasterizer.render(widthDp, heightDp, firstTime, dotColor)?.asImageBitmap()
                }
            renderedSpec = spec
        }
        shaderTime = elapsedShaderTime()
        while (moving) {
            delay(BackdropClock.TICK_MS)
            val t = elapsedShaderTime()
            frame =
                withContext(Dispatchers.Default) {
                    rasterizer.render(widthDp, heightDp, t, dotColor)?.asImageBitmap()
                }
        }
    }

    Canvas(
        modifier =
            modifier.onSizeChanged { next ->
                if (next != boxSize) boxSize = next
            },
    ) {
        val current = frame
        if (current != null) {
            drawImage(
                image = current,
                dstOffset = IntOffset.Zero,
                dstSize = IntSize(max(size.width.roundToInt(), 1), max(size.height.roundToInt(), 1)),
                alpha = grainAlphaProvider().coerceIn(0f, 1f),
                filterQuality = FilterQuality.None,
            )
        }
        drawRect(brush = fadeBrush)
    }
}

private data class PictureCacheKey(
    val picture: BakedPicture,
    val look: BackdropLook,
    val palette: SikemuxPalette,
    val size: IntSize,
)

@RequiresApi(Build.VERSION_CODES.TIRAMISU)
@Composable
private fun PictureShaderLayer(
    picture: BakedPicture,
    look: BackdropLook,
    palette: SikemuxPalette,
    modifier: Modifier = Modifier,
) {
    val density = LocalDensity.current.density
    val shader = remember { runCatching { RuntimeShader(BACKDROP_PICTURE_AGSL) }.getOrNull() }
    if (shader == null) {
        StaticFallbackBackdrop(palette = palette, strength = look.strength, modifier = modifier)
        return
    }
    val atlasShader =
        remember(picture.atlas) {
            BitmapShader(picture.atlas, Shader.TileMode.CLAMP, Shader.TileMode.CLAMP)
        }
    val brush =
        remember(shader, atlasShader) {
            shader.setInputShader("uAtlas", atlasShader)
            ShaderBrush(shader)
        }
    val layer = rememberGraphicsLayer()
    val dark = if (look.hasCustomInks) look.inkDark ?: Color.Transparent else Color.Transparent
    val middle = if (look.hasCustomInks) look.inkMiddle ?: Color.Transparent else palette.accent
    val light = if (look.hasCustomInks) look.inkLight ?: Color.Transparent else palette.ink
    var recordedKey by remember { mutableStateOf<PictureCacheKey?>(null) }
    var bakedBitmap by remember { mutableStateOf<ImageBitmap?>(null) }

    LaunchedEffect(recordedKey) {
        if (recordedKey != null) {
            bakedBitmap = runCatching { layer.toImageBitmap() }.getOrNull()
        }
    Canvas(modifier = modifier) {
        drawRect(brush = brush)
    }

    Box(
        modifier =
            modifier.drawWithCache {
                val targetSize = IntSize(max(size.width.roundToInt(), 1), max(size.height.roundToInt(), 1))
                layer.compositingStrategy = CompositingStrategy.Offscreen
                onDrawBehind {
                    val key = PictureCacheKey(picture, look, palette, targetSize)
                    if (recordedKey != key) {
                        recordedKey = key
                        bakedBitmap = null
                        layer.record(size = targetSize) {
                            shader.setFloatUniform("uSize", size.width / density, size.height / density)
                            shader.setFloatUniform("uDensity", density)
                            shader.setFloatUniform(
                                "uAtlasSize",
                                picture.atlas.width.toFloat(),
                                picture.atlas.height.toFloat(),
                            )
                            shader.setFloatUniform("uAspect", picture.aspect)
                            shader.setFloatUniform("uDotSize", look.dotSize)
                            shader.setFloatUniform("uPattern", look.pattern.shaderValue)
                            shader.setFloatUniform("uContrast", look.contrast)
                            shader.setFloatUniform("uBrightness", look.brightness)
                            shader.setFloatUniform("uGlow", look.glow)
                            shader.setFloatUniform("uOwnColours", if (look.ownColours) 1f else 0f)
                            shader.setFloatUniform("uFull", if (look.coverage == BackdropCoverage.Full) 1f else 0f)
                            shader.setFloatUniform("uStrength", min(BackdropClock.PICTURE_OPACITY * look.strength, 1f))
                            shader.setFloatUniform("uDark", dark.red, dark.green, dark.blue, dark.alpha)
                            shader.setFloatUniform("uMiddle", middle.red, middle.green, middle.blue, middle.alpha)
                            shader.setFloatUniform("uLight", light.red, light.green, light.blue, light.alpha)
                            drawRect(brush = brush)
                        }
                    }
                    val cached = bakedBitmap
                    if (cached != null) {
                        drawImage(image = cached, dstOffset = IntOffset.Zero, dstSize = targetSize)
                    } else {
                        drawLayer(layer)
                    }
                }
            },
    )
}

@Composable
private fun StaticFallbackBackdrop(
    palette: SikemuxPalette,
    strength: Float,
    modifier: Modifier = Modifier,
) {
    val topTint = palette.accent.copy(alpha = (0.12f * strength).coerceIn(0f, 0.24f))
    val midTint = palette.shaderDot.copy(alpha = (0.45f * strength).coerceIn(0f, 0.65f))
    val brush =
        remember(topTint, midTint, palette.ground) {
            Brush.verticalGradient(
                0f to topTint,
                0.35f to midTint,
                0.8f to palette.ground.copy(alpha = 0.92f),
                1f to palette.ground,
            )
        }
    Canvas(modifier = modifier) {
        drawRect(brush = brush)
    }
}

private fun elapsedShaderTime(): Float =
    ((SystemClock.elapsedRealtime() - BackdropClock.originMs) / 1000f) * BackdropClock.SPEED
