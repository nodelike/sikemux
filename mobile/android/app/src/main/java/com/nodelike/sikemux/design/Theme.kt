package com.nodelike.sikemux.design

import androidx.compose.material3.ColorScheme
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.runtime.remember

object SikemuxTheme {
    val palette: SikemuxPalette
        @Composable
        @ReadOnlyComposable
        get() = LocalSikemuxPalette.current

    val typography: SikemuxTypography
        @Composable
        @ReadOnlyComposable
        get() = LocalSikemuxTypography.current

    val reducedMotion: Boolean
        @Composable
        @ReadOnlyComposable
        get() = LocalReducedMotion.current
}

@Composable
fun SikemuxTheme(
    palette: SikemuxPalette = SikemuxPalette.Standard,
    typography: SikemuxTypography = SikemuxTypography.Default,
    reducedMotion: Boolean = rememberReducedMotion(),
    content: @Composable () -> Unit,
) {
    val colorScheme = remember(palette) { palette.toMaterialColorScheme() }
    val materialTypography = remember(typography) { typography.toMaterialTypography() }
    val pillSizer = rememberInlinePillSizer(typography)
    val bars = LocalBarIcons.current ?: remember { BarIcons() }
    FollowBarIcons(bars, palette.isLight)

    CompositionLocalProvider(
        LocalSikemuxPalette provides palette,
        LocalBarIcons provides bars,
        LocalSikemuxTypography provides typography,
        LocalInlinePillSizer provides pillSizer,
        LocalReducedMotion provides reducedMotion,
        LocalContentColor provides palette.ink,
    ) {
        MaterialTheme(
            colorScheme = colorScheme,
            typography = materialTypography,
            content = content,
        )
    }
}

private fun SikemuxPalette.toMaterialColorScheme(): ColorScheme =
    if (isLight) {
        lightColorScheme(
            primary = accent,
            onPrimary = ground,
            secondary = live,
            onSecondary = ground,
            background = ground,
            onBackground = ink,
            surface = raised,
            onSurface = ink,
            surfaceVariant = overlay,
            onSurfaceVariant = secondary,
            outline = border,
            outlineVariant = borderStrong,
            error = danger,
            onError = ground,
        )
    } else {
        darkColorScheme(
            primary = accent,
            onPrimary = ground,
            secondary = live,
            onSecondary = ground,
            background = ground,
            onBackground = ink,
            surface = raised,
            onSurface = ink,
            surfaceVariant = overlay,
            onSurfaceVariant = secondary,
            outline = border,
            outlineVariant = borderStrong,
            error = danger,
            onError = ground,
        )
    }

private fun SikemuxTypography.toMaterialTypography(): Typography =
    Typography(
        headlineSmall = title,
        titleMedium = heading,
        bodyLarge = body,
        bodyMedium = meta,
        labelLarge = label,
        labelSmall = section,
    )
