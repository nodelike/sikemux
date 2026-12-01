package com.nodelike.sikemux.design

import androidx.compose.runtime.Immutable
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.ui.unit.dp

val LocalBottomBarClearance = compositionLocalOf { 0.dp }

@Immutable
object SikemuxRadius {
    val chip = 4.dp
    val inlinePill = 5.dp
    val trackItem = 7.dp
    val rowPress = 9.dp
    val control = 10.dp
    val row = 12.dp
    val card = 14.dp
    val sheet = 22.dp
}

@Immutable
object SikemuxSpace {
    val s0 = 2.dp
    val s1 = 4.dp
    val s1h = 6.dp
    val s2 = 8.dp
    val s2h = 10.dp
    val s3 = 12.dp
    val s3h = 14.dp
    val s4 = 16.dp
    val s5 = 20.dp
    val s6 = 24.dp
}
