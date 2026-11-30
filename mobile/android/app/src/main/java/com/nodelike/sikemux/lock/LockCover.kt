package com.nodelike.sikemux.lock

import android.app.Activity
import android.content.Context
import android.content.ContextWrapper
import android.os.Build
import android.view.WindowManager
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.blur
import androidx.compose.ui.platform.LocalContext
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
    val context = LocalContext.current

    DisposableEffect(context, state.on) {
        val window = context.findActivity()?.window
        if (window != null) {
            if (state.on) {
                window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
            } else {
                window.clearFlags(WindowManager.LayoutParams.FLAG_SECURE)
            }
        }
        onDispose {
            if (!state.on) {
                window?.clearFlags(WindowManager.LayoutParams.FLAG_SECURE)
            }
        }
    }

    val concealed = state.phase != LockPhase.Open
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
                        .background(palette.ground),
            ) {
                if (state.phase == LockPhase.Locked) {
                    LockScreen(store = store)
                }
            }
        }
    }
}

private tailrec fun Context.findActivity(): Activity? =
    when (this) {
        is Activity -> this
        is ContextWrapper -> baseContext.findActivity()
        else -> null
    }
