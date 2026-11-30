package com.nodelike.sikemux.design

import android.graphics.Matrix
import android.graphics.RectF
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.asAndroidPath
import androidx.compose.ui.graphics.vector.PathParser
import org.xmlpull.v1.XmlPullParser
import org.xmlpull.v1.XmlPullParserFactory
import java.io.StringReader
import kotlin.math.min

internal class SvgParser {
    private data class Group(
        var fill: String? = null,
        var stroke: String? = null,
        var strokeWidth: String? = null,
        var opacity: Float = 1f,
        var clip: Path? = null,
        var matrix: Matrix = Matrix(),
    )

    private class PendingGradient(
        val id: String,
        val radial: Boolean,
        val attrs: Map<String, String>,
        val stops: MutableList<Pair<Float, Color>> = mutableListOf(),
    )

    private var viewBox: FloatArray? = null
    private val items = mutableListOf<SvgItem>()
    private val groups = ArrayDeque<Group>().apply { addLast(Group()) }
    private val gradients = HashMap<String, SvgPaint>()
    private val clips = HashMap<String, Path>()
    private var gradient: PendingGradient? = null
    private var clipId: String? = null
    private var clipPath: Path? = null

    fun read(svg: String): SvgDrawing? {
        val parser = XmlPullParserFactory.newInstance().newPullParser()
        parser.setInput(StringReader(svg))
        var event = parser.eventType
        while (event != XmlPullParser.END_DOCUMENT) {
            when (event) {
                XmlPullParser.START_TAG -> onStart(parser.name, attrsOf(parser))
                XmlPullParser.END_TAG -> onEnd(parser.name)
            }
            event = parser.next()
        }
        val box = viewBox ?: return null
        return SvgDrawing(box[0], box[1], box[2], box[3], items)
    }

    private fun onStart(
        name: String,
        a: Map<String, String>,
    ) {
        when (name) {
            "svg" -> parseViewBox(a["viewBox"])
            "g" -> pushGroup(a)
            "linearGradient", "radialGradient" ->
                gradient = PendingGradient(a["id"].orEmpty(), name == "radialGradient", a)
            "stop" -> addStop(a)
            "clipPath" -> {
                clipId = a["id"].orEmpty()
                clipPath = Path()
            }
            else -> addShape(name, a)
        }
    }

    private fun onEnd(name: String) {
        when (name) {
            "g" -> if (groups.size > 1) groups.removeLast()
            "linearGradient", "radialGradient" -> finishGradient()
            "clipPath" -> {
                val id = clipId
                val path = clipPath
                if (id != null && path != null) clips[id] = path
                clipId = null
                clipPath = null
            }
        }
    }

    private fun parseViewBox(raw: String?) {
        val nums = (raw ?: "0 0 24 24").trim().split(WHITESPACE).mapNotNull { it.toFloatOrNull() }
        if (nums.size == 4) viewBox = floatArrayOf(nums[0], nums[1], nums[2], nums[3])
    }

    private fun pushGroup(a: Map<String, String>) {
        val parent = groups.last()
        val m = Matrix(parent.matrix)
        parseTransform(a["transform"])?.let { m.preConcat(it) }
        groups.addLast(
            Group(
                fill = a["fill"] ?: parent.fill,
                stroke = a["stroke"] ?: parent.stroke,
                strokeWidth = a["stroke-width"] ?: parent.strokeWidth,
                opacity = parent.opacity * (a["opacity"]?.toFloatOrNull() ?: 1f),
                clip = urlId(a["clip-path"])?.let { clips[it] } ?: parent.clip,
                matrix = m,
            ),
        )
    }

    private fun addStop(a: Map<String, String>) {
        val hex = a["stop-color"] ?: return
        val offset = parseFraction(a["offset"]) ?: 0f
        gradient?.stops?.add(offset to parseSvgColor(hex))
    }

    private fun finishGradient() {
        val g = gradient ?: return
        gradient = null
        val stops = g.stops.ifEmpty { return }
        gradients[g.id] =
            if (g.radial) {
                SvgPaint.Radial(
                    stops = stops,
                    cx = parseFraction(g.attrs["cx"]) ?: 0.5f,
                    cy = parseFraction(g.attrs["cy"]) ?: 0.5f,
                    r = parseFraction(g.attrs["r"]) ?: 0.5f,
                )
            } else {
                SvgPaint.Linear(
                    stops = stops,
                    x1 = parseFraction(g.attrs["x1"]) ?: 0f,
                    y1 = parseFraction(g.attrs["y1"]) ?: 0f,
                    x2 = parseFraction(g.attrs["x2"]) ?: 1f,
                    y2 = parseFraction(g.attrs["y2"]) ?: 0f,
                )
            }
    }

    private fun addShape(
        name: String,
        a: Map<String, String>,
    ) {
        val raw = buildShape(name, a) ?: return
        val group = groups.last()
        val combined = Matrix(group.matrix)
        parseTransform(a["transform"])?.let { combined.preConcat(it) }
        if (!combined.isIdentity) raw.asAndroidPath().transform(combined)
        val activeClip = clipPath
        if (activeClip != null) {
            activeClip.addPath(raw)
            return
        }
        val fill = a["fill"] ?: group.fill ?: "#000"
        val stroke = a["stroke"] ?: group.stroke
        val rectF = RectF()
        raw.asAndroidPath().computeBounds(rectF, true)
        items.add(
            SvgItem(
                path = raw,
                bounds = Rect(rectF.left, rectF.top, rectF.right, rectF.bottom),
                fill = resolvePaint(fill),
                stroke = stroke?.let(::resolvePaint),
                strokeStyle = parseStrokeStyle(a, group),
                opacity = group.opacity * (a["opacity"]?.toFloatOrNull() ?: 1f),
                fillOpacity = a["fill-opacity"]?.toFloatOrNull() ?: 1f,
                clip = group.clip,
            ),
        )
    }

    private fun parseStrokeStyle(
        a: Map<String, String>,
        group: Group,
    ): SvgStroke {
        val dash =
            a["stroke-dasharray"]
                ?.split(DASH_SEP)
                ?.mapNotNull { it.toFloatOrNull() }
                ?.takeIf { it.isNotEmpty() }
                ?.let { if (it.size % 2 == 1) (it + it).toFloatArray() else it.toFloatArray() }
        val cap =
            when (a["stroke-linecap"]) {
                "round" -> StrokeCap.Round
                "square" -> StrokeCap.Square
                else -> StrokeCap.Butt
            }
        val join =
            when (a["stroke-linejoin"]) {
                "round" -> StrokeJoin.Round
                "bevel" -> StrokeJoin.Bevel
                else -> StrokeJoin.Miter
            }
        return SvgStroke(
            width = (a["stroke-width"] ?: group.strokeWidth)?.toFloatOrNull() ?: 1f,
            cap = cap,
            join = join,
            dash = dash,
        )
    }

    private fun buildShape(
        name: String,
        a: Map<String, String>,
    ): Path? {
        fun n(key: String): Float = a[key]?.toFloatOrNull() ?: 0f
        return when (name) {
            "path" -> a["d"]?.let { PathParser().parsePathString(it).toPath() }
            "circle" -> {
                val cx = n("cx")
                val cy = n("cy")
                val r = n("r")
                ovalPath(cx - r, cy - r, cx + r, cy + r)
            }
            "ellipse" -> {
                val cx = n("cx")
                val cy = n("cy")
                val rx = n("rx")
                val ry = n("ry")
                ovalPath(cx - rx, cy - ry, cx + rx, cy + ry)
            }
            "rect" -> {
                val x = n("x")
                val y = n("y")
                val w = n("width")
                val h = n("height")
                val rx = if (a.containsKey("rx")) n("rx") else n("ry")
                val ry = if (a.containsKey("ry")) n("ry") else rx
                Path().apply {
                    asAndroidPath().addRoundRect(
                        x,
                        y,
                        x + w,
                        y + h,
                        min(rx, w * 0.5f),
                        min(ry, h * 0.5f),
                        android.graphics.Path.Direction.CW,
                    )
                }
            }
            else -> null
        }
    }

    private fun ovalPath(
        left: Float,
        top: Float,
        right: Float,
        bottom: Float,
    ): Path =
        Path().apply {
            asAndroidPath().addOval(left, top, right, bottom, android.graphics.Path.Direction.CW)
        }

    private fun resolvePaint(value: String): SvgPaint? {
        val trimmed = value.trim()
        if (trimmed == "none") return null
        urlId(trimmed)?.let { return gradients[it] }
        return SvgPaint.Solid(parseSvgColor(trimmed))
    }

    private fun attrsOf(parser: XmlPullParser): Map<String, String> {
        val count = parser.attributeCount
        if (count == 0) return emptyMap()
        val map = HashMap<String, String>(count)
        for (i in 0 until count) map[parser.getAttributeName(i)] = parser.getAttributeValue(i)
        return map
    }

    companion object {
        private val WHITESPACE = Regex("\\s+")
        private val DASH_SEP = Regex("[\\s,]+")

        private fun urlId(value: String?): String? {
            if (value == null || !value.startsWith("url(#") || !value.endsWith(")")) return null
            return value.substring(5, value.length - 1)
        }

        private fun parseFraction(raw: String?): Float? {
            val trimmed = raw?.trim() ?: return null
            return if (trimmed.endsWith("%")) {
                trimmed.dropLast(1).toFloatOrNull()?.div(100f)
            } else {
                trimmed.toFloatOrNull()
            }
        }

        private fun parseTransform(raw: String?): Matrix? {
            if (raw.isNullOrBlank()) return null
            val open = raw.indexOf('(')
            val close = raw.indexOf(')', open + 1)
            if (open < 0 || close < 0) return null
            val kind = raw.substring(0, open).trim()
            val args = raw.substring(open + 1, close).trim().split(DASH_SEP).mapNotNull { it.toFloatOrNull() }
            if (args.isEmpty()) return null
            return Matrix().apply {
                when (kind) {
                    "rotate" ->
                        if (args.size >= 3) {
                            setRotate(args[0], args[1], args[2])
                        } else {
                            setRotate(args[0])
                        }
                    "translate" -> setTranslate(args[0], args.getOrElse(1) { 0f })
                    "scale" -> setScale(args[0], args.getOrElse(1) { args[0] })
                }
            }
        }

        private fun parseSvgColor(raw: String): Color {
            val lower = raw.trim().lowercase()
            val clean =
                when (lower) {
                    "white" -> "ffffff"
                    "black" -> "000000"
                    else -> lower.removePrefix("#")
                }
            val hex = if (clean.length == 3) buildString(6) { clean.forEach { append(it).append(it) } } else clean
            val rgb = hex.toLongOrNull(16) ?: 0L
            return Color(0xFF000000L or (rgb and 0xFFFFFFL))
        }
    }
}
