package com.nodelike.sikemux.app

import com.nodelike.sikemux.core.ShowcaseWorld

/** Hosts on a light theme, for pictures of the light look. */
internal object ShowcasePalette {
    private const val NO_PALETTE = """"palette": {}"""

    val LIGHT =
        mapOf(
            "sunken" to "#ececef",
            "ground" to "#f7f7f9",
            "raised" to "#ffffff",
            "overlay" to "#fbfbfc",
            "composer" to "#ffffff",
            "border" to "#dedee3",
            "borderStrong" to "#c4c4cc",
            "rest" to "#b4b4bd",
            "ink" to "#1b1a20",
            "secondary" to "#4b4954",
            "tertiary" to "#66636f",
            "inkDim" to "#66636f",
            "inkFaint" to "#7a7783",
            "active" to "rgba(27, 26, 32, 0.08)",
            "selected" to "rgba(110, 68, 214, 0.12)",
            "borderSelected" to "rgba(110, 68, 214, 0.42)",
            "accent" to "#6e44d6",
            "accentSoft" to "rgba(110, 68, 214, 0.1)",
            "live" to "#1c8a4d",
            "warn" to "#9a6400",
            "danger" to "#cc3340",
            "shaderDot" to "#dedee3",
        )

    fun paint(
        world: ShowcaseWorld,
        palette: Map<String, String>,
    ): ShowcaseWorld {
        val tokens = palette.entries.joinToString { (name, value) -> "\"$name\": \"$value\"" }
        val colors = "\"palette\": {$tokens}"
        return world.copy(viewsByCore = world.viewsByCore.mapValues { (_, view) -> view.replace(NO_PALETTE, colors) })
    }
}
