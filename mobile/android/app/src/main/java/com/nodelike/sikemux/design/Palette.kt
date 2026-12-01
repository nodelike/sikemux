package com.nodelike.sikemux.design

import androidx.compose.runtime.Immutable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import kotlin.math.roundToInt

@Immutable
data class SikemuxPalette(
    val sunken: Color = Color(0xFF060607),
    val ground: Color = Color(0xFF0B0B0D),
    val raised: Color = Color(0xFF171719),
    val overlay: Color = Color(0xFF121214),
    val composer: Color = Color(0xFF131316),
    val border: Color = Color(0xFF1E1E21),
    val borderStrong: Color = Color(0xFF333336),
    val rest: Color = Color(0xFF47474B),
    val ink: Color = Color(0xFFE7E5EF),
    val secondary: Color = Color(0xFFABAAB1),
    val tertiary: Color = Color(0xFF86858C),
    val inkDim: Color = Color(0xFF8B8898),
    val inkFaint: Color = Color(0xFF736F80),
    val active: Color = Color(0x1AE7E5EF),
    val selected: Color = Color(0x24A277FF),
    val borderSelected: Color = Color(0x6BA277FF),
    val accent: Color = Color(0xFFA277FF),
    val accentSoft: Color = Color(0x1AA277FF),
    val live: Color = Color(0xFF61FFCA),
    val warn: Color = Color(0xFFFFCA85),
    val danger: Color = Color(0xFFFF6767),
    val cmd: Color = Color(0xFFFF6AC1),
    val host: Color = Color(0xFF9D7CEB),
    val ssh: Color = Color(0xFFD966AE),
    val treeSpine: Color = Color(0xFF634C94),
    val treeTick: Color = Color(0xB8A277FF),
    val gitAdded: Color = Color(0xFF81B88B),
    val gitModified: Color = Color(0xFFE2C08D),
    val gitDeleted: Color = Color(0xFFD75F47),
    val gitRenamed: Color = Color(0xFF6C8CD5),
    val toolRead: Color = Color(0xFF7183C0),
    val toolEdit: Color = Color(0xFFCDAF86),
    val toolDelete: Color = Color(0xFFC25E4B),
    val toolRun: Color = Color(0xFFD966AE),
    val toolMcp: Color = Color(0xFF6FD6B9),
    val shaderDot: Color = Color(0xFF151517),
    val isLight: Boolean = false,
) {
    companion object {
        val Standard = SikemuxPalette()

        fun fromPublished(published: Map<String, String>?): SikemuxPalette {
            if (published.isNullOrEmpty()) return Standard

            fun pick(
                key: String,
                fallback: Color,
            ): Color = published[key]?.takeIf { it.isNotBlank() }?.let(::parsePaletteColor) ?: fallback

            val groundRaw = published["ground"]
            val light = if (groundRaw != null) luminanceOf(groundRaw) > 0.5 else Standard.isLight
            return SikemuxPalette(
                sunken = pick("sunken", Standard.sunken),
                ground = pick("ground", Standard.ground),
                raised = pick("raised", Standard.raised),
                overlay = pick("overlay", Standard.overlay),
                composer = pick("composer", Standard.composer),
                border = pick("border", Standard.border),
                borderStrong = pick("borderStrong", Standard.borderStrong),
                rest = pick("rest", Standard.rest),
                ink = pick("ink", Standard.ink),
                secondary = pick("secondary", Standard.secondary),
                tertiary = pick("tertiary", Standard.tertiary),
                inkDim = pick("inkDim", Standard.inkDim),
                inkFaint = pick("inkFaint", Standard.inkFaint),
                active = pick("active", Standard.active),
                selected = pick("selected", Standard.selected),
                borderSelected = pick("borderSelected", Standard.borderSelected),
                accent = pick("accent", Standard.accent),
                accentSoft = pick("accentSoft", Standard.accentSoft),
                live = pick("live", Standard.live),
                warn = pick("warn", Standard.warn),
                danger = pick("danger", Standard.danger),
                cmd = pick("cmd", Standard.cmd),
                host = pick("host", Standard.host),
                ssh = pick("ssh", Standard.ssh),
                treeSpine = pick("treeSpine", Standard.treeSpine),
                treeTick = pick("treeTick", Standard.treeTick),
                gitAdded = pick("gitAdded", Standard.gitAdded),
                gitModified = pick("gitModified", Standard.gitModified),
                gitDeleted = pick("gitDeleted", Standard.gitDeleted),
                gitRenamed = pick("gitRenamed", Standard.gitRenamed),
                toolRead = pick("toolRead", Standard.toolRead),
                toolEdit = pick("toolEdit", Standard.toolEdit),
                toolDelete = pick("toolDelete", Standard.toolDelete),
                toolRun = pick("toolRun", Standard.toolRun),
                toolMcp = pick("toolMcp", Standard.toolMcp),
                shaderDot = pick("shaderDot", Standard.shaderDot),
                isLight = light,
            )
        }
    }
}

val LocalSikemuxPalette = staticCompositionLocalOf { SikemuxPalette.Standard }

fun parsePaletteColor(raw: String): Color? {
    val channels = parseColorChannels(raw) ?: return null
    return Color(
        red = channels.red,
        green = channels.green,
        blue = channels.blue,
        alpha = channels.alpha,
    )
}

fun luminanceOf(raw: String): Double {
    val channels = parseColorChannels(raw) ?: return 0.0
    return 0.2126 * channels.red + 0.7152 * channels.green + 0.0722 * channels.blue
}

fun Color.mixedWith(
    other: Color,
    weight: Float,
): Color {
    val w = weight.coerceIn(0f, 1f)
    val inv = 1f - w
    return Color(
        red = red * w + other.red * inv,
        green = green * w + other.green * inv,
        blue = blue * w + other.blue * inv,
        alpha = 1f,
    )
}

@Immutable
internal data class RgbaChannels(
    val red: Float,
    val green: Float,
    val blue: Float,
    val alpha: Float,
)

internal fun parseColorChannels(raw: String): RgbaChannels? {
    val value = raw.trim().lowercase()
    return if (value.startsWith("rgb")) {
        parseRgbChannels(value)
    } else {
        parseHexChannels(value)
    }
}

private fun parseRgbChannels(value: String): RgbaChannels? {
    val open = value.indexOf('(')
    val close = value.lastIndexOf(')')
    if (open < 0 || close <= open) return null
    val parts =
        value.substring(open + 1, close)
            .split(',', ' ', '/')
            .mapNotNull { it.trim().takeIf(String::isNotEmpty)?.toFloatOrNull() }
    if (parts.size < 3) return null
    val alpha = if (parts.size > 3) parts[3].coerceIn(0f, 1f) else 1f
    return RgbaChannels(
        red = (parts[0] / 255f).coerceIn(0f, 1f),
        green = (parts[1] / 255f).coerceIn(0f, 1f),
        blue = (parts[2] / 255f).coerceIn(0f, 1f),
        alpha = alpha,
    )
}

private fun parseHexChannels(value: String): RgbaChannels? {
    var hex = value.removePrefix("#")
    if (hex.length == 3) {
        hex =
            buildString(6) {
                for (ch in hex) {
                    append(ch)
                    append(ch)
                }
            }
    }
    if (hex.length != 6 && hex.length != 8) return null
    val parsed = hex.toLongOrNull(16) ?: return null
    val rgb = if (hex.length == 8) parsed ushr 8 else parsed
    val alpha = if (hex.length == 8) (parsed and 0xFF).toFloat() / 255f else 1f
    return RgbaChannels(
        red = ((rgb ushr 16) and 0xFF).toFloat() / 255f,
        green = ((rgb ushr 8) and 0xFF).toFloat() / 255f,
        blue = (rgb and 0xFF).toFloat() / 255f,
        alpha = alpha,
    )
}

internal fun Color.toPremultipliedFloatArray(): FloatArray =
    floatArrayOf(red * alpha, green * alpha, blue * alpha, alpha)

internal fun Color.toStraightFloatArray(): FloatArray = floatArrayOf(red, green, blue, alpha)

internal fun Color.toArgbInt(): Int {
    val a = (alpha * 255f).roundToInt().coerceIn(0, 255)
    val r = (red * 255f).roundToInt().coerceIn(0, 255)
    val g = (green * 255f).roundToInt().coerceIn(0, 255)
    val b = (blue * 255f).roundToInt().coerceIn(0, 255)
    return (a shl 24) or (r shl 16) or (g shl 8) or b
}
