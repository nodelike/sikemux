package com.nodelike.sikemux.asks

import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.CallAsker
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxMark
import com.nodelike.sikemux.design.SikemuxTheme

@Composable
fun AskerMark(
    asker: CallAsker,
    modifier: Modifier = Modifier,
    size: Dp = 18.dp,
) {
    val palette = SikemuxTheme.palette
    if (asker.chief == true) {
        SikemuxMark(size = size, tint = palette.accent, modifier = modifier)
        return
    }
    val brand = cliMarks[asker.cli.lowercase()]
    val vector = brand?.second ?: PhoneIcons.Agent
    val tint = if (brand != null && PhoneIcons.isMulticolor(brand.first)) null else palette.secondary
    BrandMark(vector = vector, size = size, tint = tint, modifier = modifier)
}

private val cliMarks: Map<String, Pair<String, ImageVector>> by lazy {
    mapOf(
        "claude" to ("Claude" to PhoneIcons.Claude),
        "codex" to ("Codex" to PhoneIcons.Codex),
        "pi" to ("Pi" to PhoneIcons.Pi),
        "opencode" to ("OpenCode" to PhoneIcons.OpenCode),
        "omp" to ("Omp" to PhoneIcons.Omp),
        "grok" to ("Grok" to PhoneIcons.Grok),
        "muse" to ("Muse" to PhoneIcons.Muse),
        "antigravity" to ("Antigravity" to PhoneIcons.Antigravity),
        "hermes" to ("Hermes" to PhoneIcons.Hermes),
    )
}
