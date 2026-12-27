package com.nodelike.sikemux.app

import android.app.Activity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.platform.LocalContext
import com.nodelike.sikemux.core.openAppIntent
import com.nodelike.sikemux.dictate.DictateDeps
import com.nodelike.sikemux.dictate.DictateGraph
import com.nodelike.sikemux.dictate.DictateStage
import com.nodelike.sikemux.dictate.dictateIntent

internal fun dictateDeps(
    container: AppContainer,
    stage: () -> DictateStage?,
): DictateDeps =
    DictateDeps(
        plumbing = container.dictation,
        hub = container.hub,
        lockStore = container.lockStore,
        hostTheme = hostThemes(container),
        holdHosts = container.hostForeground::hold,
        handOff = { container.router.handoffDictationDraft(it.core, it.agentId, it.text, it.project) },
        openApp = { it.startActivity(openAppIntent(it)) },
        stage = stage,
    )

internal val Activity.dictateDeps: DictateDeps get() = (application as DictateGraph).dictateDeps

/** A dictation link that reached the main screen opens the dictation sheet over it. */
@Composable
internal fun OpenDictateRequests(router: Router) {
    val context = LocalContext.current
    val request by router.activeDictateRequest.collectAsState()
    LaunchedEffect(request) {
        router.consumeDictateRequest()?.let { context.startActivity(dictateIntent(context, it)) }
    }
}
