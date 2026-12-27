package com.nodelike.sikemux.design

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.text.InlineTextContent
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.sp

/** The small mark drawn before a link in running text. */
internal fun inlineLinkMark(
    pillSizer: InlinePillSizer,
    vector: ImageVector,
    tint: Color,
    fontSizeSp: Float,
): InlineTextContent =
    InlineTextContent(pillSizer.iconPlaceholder()) {
        val iconSize = with(LocalDensity.current) { (fontSizeSp * 0.83f).sp.toDp() }
        Box(
            contentAlignment = Alignment.BottomStart,
            modifier = Modifier.fillMaxSize(),
        ) {
            BrandMark(vector = vector, size = iconSize, tint = tint)
        }
    }
