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
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ShaderBrush
import androidx.compose.ui.platform.LocalDensity
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import java.io.File
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.math.max
import kotlin.math.min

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
    val revealAlpha by animateFloatAsState(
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
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            val activePicture = picture
            if (activePicture != null) {
                PictureShaderLayer(
                    picture = activePicture,
                    look = look,
                    palette = palette,
                    modifier = Modifier.fillMaxSize().alpha(revealAlpha),
                )
            } else {
                val grainAlpha = min(BackdropClock.GRAIN_OPACITY * look.strength, 1f) * revealAlpha
                GrainShaderLayer(
                    palette = palette,
                    reducedMotion = reducedMotion,
                    modifier = Modifier.fillMaxSize().alpha(grainAlpha),
                )
                GrainFadeOverlay(palette = palette, modifier = Modifier.fillMaxSize())
            }
        } else {
            StaticFallbackBackdrop(
                palette = palette,
                strength = look.strength,
                modifier = Modifier.fillMaxSize().alpha(revealAlpha),
            )
        }
    }
}

@RequiresApi(Build.VERSION_CODES.TIRAMISU)
@Composable
private fun GrainShaderLayer(
    palette: SikemuxPalette,
    reducedMotion: Boolean,
    modifier: Modifier = Modifier,
) {
    val density = LocalDensity.current.density
    val shader = remember { runCatching { RuntimeShader(BACKDROP_GRAIN_AGSL) }.getOrNull() }
    if (shader == null) {
        StaticFallbackBackdrop(palette = palette, strength = 1f, modifier = modifier)
        return
    }
    val brush = remember(shader) { ShaderBrush(shader) }
    val lifecycleOwner = LocalLifecycleOwner.current
    var resumed by remember {
        mutableStateOf(lifecycleOwner.lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED))
    }

    DisposableEffect(lifecycleOwner) {
        val observer =
            LifecycleEventObserver { _, event ->
                resumed =
                    when (event) {
                        Lifecycle.Event.ON_RESUME -> true
                        Lifecycle.Event.ON_PAUSE, Lifecycle.Event.ON_STOP -> false
                        else -> resumed
                    }
            }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }

    var shaderTime by remember { mutableFloatStateOf(BackdropClock.STILL_AT) }
    val moving = resumed && !reducedMotion && !BackdropPause.paused

    LaunchedEffect(moving, reducedMotion) {
        if (reducedMotion) {
            shaderTime = BackdropClock.STILL_AT
            return@LaunchedEffect
        }
        shaderTime = elapsedShaderTime()
        while (moving) {
            delay(BackdropClock.TICK_MS)
            shaderTime = elapsedShaderTime()
        }
    }

    Canvas(modifier = modifier) {
        shader.setFloatUniform("uSize", size.width / density, size.height / density)
        shader.setFloatUniform("uDensity", density)
        shader.setFloatUniform("uTime", shaderTime)
        val dot = palette.shaderDot
        shader.setFloatUniform("uInk", dot.red, dot.green, dot.blue, dot.alpha)
        drawRect(brush = brush)
    }
}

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

    val dark = if (look.hasCustomInks) look.inkDark ?: Color.Transparent else Color.Transparent
    val middle = if (look.hasCustomInks) look.inkMiddle ?: Color.Transparent else palette.accent
    val light = if (look.hasCustomInks) look.inkLight ?: Color.Transparent else palette.ink

    Canvas(modifier = modifier) {
        shader.setFloatUniform("uSize", size.width / density, size.height / density)
        shader.setFloatUniform("uDensity", density)
        shader.setFloatUniform("uAtlasSize", picture.atlas.width.toFloat(), picture.atlas.height.toFloat())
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

@Composable
private fun GrainFadeOverlay(
    palette: SikemuxPalette,
    modifier: Modifier = Modifier,
) {
    val brush =
        remember(palette.ground) {
            Brush.verticalGradient(
                0f to palette.ground.copy(alpha = 0f),
                0.4f to palette.ground.copy(alpha = 0.55f),
                0.76f to palette.ground.copy(alpha = 0.92f),
                1f to palette.ground,
            )
        }
    Canvas(modifier = modifier) {
        drawRect(brush = brush)
    }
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
