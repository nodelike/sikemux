package com.nodelike.sikemux.design

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import kotlinx.coroutines.delay

@Composable
fun rememberMinuteClockMs(): Long {
    val active = LocalAnimationsActive.current
    var nowMs by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(active) {
        if (!active) return@LaunchedEffect
        nowMs = System.currentTimeMillis()
        while (true) {
            val current = System.currentTimeMillis()
            val remainder = 60_000L - (current % 60_000L)
            delay(remainder.coerceAtLeast(1_000L))
            nowMs = System.currentTimeMillis()
        }
    }
    return nowMs
}
