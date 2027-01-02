package com.nodelike.sikemux.app

import com.nodelike.sikemux.core.ShowcaseWorld

/** Hosts on Aura Day, in the colors the core works out for it, for pictures of the light look. */
internal object ShowcasePalette {
    private const val NO_PALETTE = """"palette": {}"""

    val LIGHT =
        mapOf(
            "ground" to "#f7f4fb",
            "sunken" to "#efebf5",
            "raised" to "#e6e3eb",
            "overlay" to "#edeaf2",
            "composer" to "#ebe8ef",
            "border" to "#dcd9e2",
            "borderStrong" to "#c3bfc9",
            "rest" to "#aca8b2",
            "ink" to "#211d2b",
            "secondary" to "#4e4a57",
            "tertiary" to "#625b70",
            "inkDim" to "#625b70",
            "inkFaint" to "#625b70",
            "active" to "rgba(33, 29, 43, 0.1)",
            "selected" to "rgba(116, 80, 199, 0.14)",
            "borderSelected" to "rgba(116, 80, 199, 0.42)",
            "accent" to "#7450c7",
            "accentSoft" to "rgba(116, 80, 199, 0.1)",
            "live" to "#247345",
            "warn" to "#875508",
            "danger" to "#c33149",
            "cmd" to "#a72b72",
            "host" to "#7054b6",
            "ssh" to "#954071",
            "treeSpine" to "#a690d6",
            "treeTick" to "rgba(116, 80, 199, 0.72)",
            "gitAdded" to "#247345",
            "gitModified" to "#875508",
            "gitDeleted" to "#aa3824",
            "gitRenamed" to "#345bad",
            "toolRead" to "#415c9f",
            "toolEdit" to "#7e5831",
            "toolDelete" to "#9a453c",
            "toolRun" to "#954071",
            "toolMcp" to "#416c55",
            "shaderDot" to "#d0c9da",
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
