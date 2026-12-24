package com.nodelike.sikemux.design

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

@Composable
fun StatusDot(
    color: Color,
    modifier: Modifier = Modifier,
    size: Dp = 7.dp,
    hollow: Boolean = false,
) {
    val shape = CircleShape
    Box(
        modifier =
            modifier
                .size(size)
                .clip(shape)
                .then(if (hollow) Modifier.border(1.5.dp, color, shape) else Modifier.background(color)),
    )
}
