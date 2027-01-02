package com.nodelike.sikemux.design

import androidx.activity.compose.LocalActivity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.window.DialogWindowProvider
import androidx.core.view.WindowCompat

/** The themes on screen, last opened on top: each host may wear its own colours over the home's. */
@Stable
internal class BarIcons {
    private val themes = mutableStateListOf<Any>()
    private val light = HashMap<Any, Boolean>()

    val topIsLight: Boolean? get() = themes.lastOrNull()?.let(light::get)

    fun set(
        theme: Any,
        isLight: Boolean,
    ) {
        light[theme] = isLight
        if (theme !in themes) themes.add(theme)
    }

    fun drop(theme: Any) {
        themes.remove(theme)
        light.remove(theme)
    }
}

internal val LocalBarIcons = staticCompositionLocalOf<BarIcons?> { null }

/** Dark status and navigation bar icons over a light palette, light ones over a dark one. */
@Composable
internal fun FollowBarIcons(
    bars: BarIcons,
    isLight: Boolean,
) {
    val window = LocalActivity.current?.window ?: return
    val theme = remember { Any() }

    fun apply() {
        val top = bars.topIsLight ?: return
        WindowCompat.getInsetsController(window, window.decorView).run {
            isAppearanceLightStatusBars = top
            isAppearanceLightNavigationBars = top
        }
    }
    DisposableEffect(bars, window) {
        onDispose {
            bars.drop(theme)
            apply()
        }
    }
    SideEffect {
        bars.set(theme, isLight)
        apply()
    }
}

/**
 * A dialog has a window of its own, so it sets its own bar icons. Call it inside the dialog.
 * [dimmedTop]: a sheet leaves the dimmed screen behind the status bar, dark in every theme.
 */
@Composable
internal fun DialogBarIcons(
    isLight: Boolean = SikemuxTheme.palette.isLight,
    dimmedTop: Boolean = false,
) {
    val view = LocalView.current
    val window = (view.parent as? DialogWindowProvider)?.window ?: return
    SideEffect {
        WindowCompat.getInsetsController(window, view).run {
            isAppearanceLightStatusBars = isLight && !dimmedTop
            isAppearanceLightNavigationBars = isLight
        }
    }
}
