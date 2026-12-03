package com.nodelike.sikemux.lock

import android.os.Build
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.blur
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.SikemuxTheme

@Composable
fun LockCover(
    store: LockStore,
    modifier: Modifier = Modifier,
    content: @Composable () -> Unit,
) {
    val state by store.state.collectAsState()
    val palette = SikemuxTheme.palette
    val concealed = state.phase != LockPhase.Open
    BackHandler(enabled = concealed) {}
    val contentModifier =
        if (concealed && Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            Modifier.fillMaxSize().blur(20.dp)
        } else {
            Modifier.fillMaxSize()
        }

    Box(modifier = modifier.fillMaxSize()) {
        Box(modifier = contentModifier) {
            content()
        }
        if (concealed) {
            Box(
                modifier =
                    Modifier
                        .fillMaxSize()
                        .background(palette.ground)
                        .pointerInput(Unit) {},
            ) {
                if (state.phase == LockPhase.Locked) {
                    LockScreen(store = store)
                }
            }
        }
    }
}
