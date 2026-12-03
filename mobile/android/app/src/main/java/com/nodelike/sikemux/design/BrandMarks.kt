package com.nodelike.sikemux.design

import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.size
import androidx.compose.material3.LocalContentColor
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.PathParser
import androidx.compose.ui.graphics.vector.group
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

@Immutable
object BrandMarks {
    val sikemux: ImageVector by lazy {
        ImageVector.Builder(
            name = "SikemuxMark",
            defaultWidth = 24.dp,
            defaultHeight = 24.dp,
            viewportWidth = 265f,
            viewportHeight = 265f,
        ).apply {
            group(translationX = -82f, translationY = -24f) {
                addPath(
                    pathData = PathParser().parsePathString("M257,72 L331,29 L331,114 Z").toNodes(),
                    fill = SolidColor(Color.White),
                )
                addPath(
                    pathData = PathParser().parsePathString("M98,199 L172,241 L98,284 Z").toNodes(),
                    fill = SolidColor(Color.White),
                )
                addPath(
                    pathData =
                        PathParser().parsePathString(
                            "M108,54 C100,72 96,90 98,104 C100,119 106,133 121,144 " +
                                "C129,151 139,158 151,164 L286,223 C297,228 306,236 313,245 " +
                                "C317,250 320,255 321,259 C327,246 331,229 331,209 " +
                                "C330,201 328,194 324,189 C319,181 314,175 308,169 " +
                                "C300,162 290,155 278,149 L143,90 C137,87 132,84 128,80 " +
                                "C122,76 117,71 108,54 Z",
                        ).toNodes(),
                    fill = SolidColor(Color.White),
                )
            }
        }.build()
    }

    val github: ImageVector by lazy {
        ImageVector.Builder(
            name = "GitHubMark",
            defaultWidth = 16.dp,
            defaultHeight = 16.dp,
            viewportWidth = 16f,
            viewportHeight = 16f,
        ).apply {
            addPath(
                pathData =
                    PathParser().parsePathString(
                        "M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 " +
                            "0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13" +
                            "-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82.72 1.21 1.87.87 2.33.66" +
                            ".07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15" +
                            "-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82.64-.18 1.32-.27 2-.27.68 0 " +
                            "1.36.09 2 .27 1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 " +
                            "1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 " +
                            "1.93-.01 2.2 0 .21.15.46.55.38A8.01 8.01 0 0 0 16 8c0-4.42-3.58-8-8-8z",
                    ).toNodes(),
                fill = SolidColor(Color.White),
            )
        }.build()
    }

    val apple: ImageVector by lazy {
        ImageVector.Builder(
            name = "AppleMark",
            defaultWidth = 24.dp,
            defaultHeight = 24.dp,
            viewportWidth = 24f,
            viewportHeight = 24f,
        ).apply {
            addPath(
                pathData =
                    PathParser().parsePathString(
                        "M12.152 6.896c-.948 0-2.415-1.078-3.96-1.04-2.04.027-3.91 1.183-4.961 3.014" +
                            "-2.117 3.675-.546 9.103 1.519 12.09 1.013 1.454 2.208 3.09 3.792 3.039 " +
                            "1.52-.065 2.09-.987 3.935-.987 1.831 0 2.35.987 3.96.948 1.637-.026 " +
                            "2.676-1.48 3.676-2.948 1.156-1.688 1.636-3.325 1.662-3.415-.039-.013" +
                            "-3.182-1.221-3.22-4.857-.026-3.04 2.48-4.494 2.597-4.559-1.429-2.09" +
                            "-3.623-2.324-4.39-2.376-2-.156-3.675 1.09-4.61 1.09zM15.53 3.83c.843" +
                            "-1.012 1.4-2.427 1.245-3.83-1.207.052-2.662.805-3.532 1.818-.78.896" +
                            "-1.454 2.338-1.273 3.714 1.338.104 2.715-.688 3.559-1.701",
                    ).toNodes(),
                fill = SolidColor(Color.White),
            )
        }.build()
    }

    val google: ImageVector by lazy {
        ImageVector.Builder(
            name = "GoogleMark",
            defaultWidth = 18.dp,
            defaultHeight = 18.dp,
            viewportWidth = 18f,
            viewportHeight = 18f,
        ).apply {
            addPath(
                pathData =
                    PathParser().parsePathString(
                        "M17.64 9.2c0-.64-.06-1.25-.16-1.84H9v3.48h4.84a4.14 4.14 0 0 1 -1.8 2.72v2.26h2.91" +
                            "c1.7-1.57 2.69-3.88 2.69-6.62z",
                    ).toNodes(),
                fill = SolidColor(Color(0xFF4285F4)),
            )
            addPath(
                pathData =
                    PathParser().parsePathString(
                        "M9 18c2.43 0 4.47-.81 5.96-2.18l-2.91-2.26c-.81.54-1.84.86-3.05.86-2.34 " +
                            "0-4.33-1.58-5.04-3.71H.96v2.33A9 9 0 0 0 9 18z",
                    ).toNodes(),
                fill = SolidColor(Color(0xFF34A853)),
            )
            addPath(
                pathData =
                    PathParser().parsePathString(
                        "M3.96 10.71A5.41 5.41 0 0 1 3.68 9c0-.59.1-1.17.28-1.71V4.96H.96A9 9 0 0 0 0 " +
                            "9c0 1.45.35 2.83.96 4.04l3-2.33z",
                    ).toNodes(),
                fill = SolidColor(Color(0xFFFBBC05)),
            )
            addPath(
                pathData =
                    PathParser().parsePathString(
                        "M9 3.58c1.32 0 2.51.45 3.44 1.35l2.58-2.58A8.98 8.98 0 0 0 9 0 9 9 0 0 0 .96 " +
                            "4.96l3 2.33C4.67 5.16 6.66 3.58 9 3.58z",
                    ).toNodes(),
                fill = SolidColor(Color(0xFFEA4335)),
            )
        }.build()
    }

    val microsoft: ImageVector by lazy {
        ImageVector.Builder(
            name = "MicrosoftMark",
            defaultWidth = 21.dp,
            defaultHeight = 21.dp,
            viewportWidth = 21f,
            viewportHeight = 21f,
        ).apply {
            addPath(
                pathData = PathParser().parsePathString("M1 1h9v9H1z").toNodes(),
                fill = SolidColor(Color(0xFFF25022)),
            )
            addPath(
                pathData = PathParser().parsePathString("M11 1h9v9h-9z").toNodes(),
                fill = SolidColor(Color(0xFF7FBA00)),
            )
            addPath(
                pathData = PathParser().parsePathString("M1 11h9v9H1z").toNodes(),
                fill = SolidColor(Color(0xFF00A4EF)),
            )
            addPath(
                pathData = PathParser().parsePathString("M11 11h9v9h-9z").toNodes(),
                fill = SolidColor(Color(0xFFFFB900)),
            )
        }.build()
    }
    val multicolorNames: Set<String> = setOf("GoogleMark", "MicrosoftMark")
}

@Composable
fun SikemuxMark(
    modifier: Modifier = Modifier,
    size: Dp = 24.dp,
    tint: Color = SikemuxTheme.palette.ink,
) {
    val filter = remember(tint) { ColorFilter.tint(tint) }
    Image(
        imageVector = BrandMarks.sikemux,
        contentDescription = null,
        colorFilter = filter,
        modifier = modifier.size(size),
    )
}

@Composable
fun BrandMark(
    vector: ImageVector,
    modifier: Modifier = Modifier,
    size: Dp = 18.dp,
    tint: Color? = LocalContentColor.current,
    contentDescription: String? = null,
) {
    val effectiveTint =
        if (vector.name in BrandMarks.multicolorNames || PhoneIcons.isMulticolor(vector.name)) null else tint
    val filter = remember(effectiveTint) { effectiveTint?.let { ColorFilter.tint(it) } }
    Image(
        imageVector = vector,
        contentDescription = contentDescription,
        colorFilter = filter,
        modifier = modifier.size(size),
    )
}
