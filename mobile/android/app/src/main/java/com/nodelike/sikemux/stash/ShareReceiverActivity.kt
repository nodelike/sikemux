package com.nodelike.sikemux.stash

import android.content.Intent
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.lifecycle.lifecycleScope
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** Opens over the app that shared something, so the person stashes it or hands it to a chief without leaving. */
class ShareReceiverActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val graph = application as? StashGraph
        if (graph == null || !intent.isShare()) {
            finish()
            return
        }
        val shared = intent
        lifecycleScope.launch {
            val read = withContext(Dispatchers.IO) { StashIntake(applicationContext).read(shared) }
            if (read.empty) {
                finish()
                return@launch
            }
            show(graph, read)
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        recreate()
    }

    private fun show(
        graph: StashGraph,
        shared: Shared,
    ) {
        val intake = StashIntake(applicationContext)
        setContent {
            CompositionLocalProvider(LocalHaptics provides Haptics.current()) {
                SikemuxTheme {
                    val paired by graph.hub.paired.collectAsState()
                    val snapshots by graph.hub.snapshots.collectAsState()
                    val chiefs =
                        remember(paired, snapshots) {
                            shareChiefs(paired.devices.map { it to snapshots[it.core]?.view })
                        }
                    ShareSheet(
                        shared = shared,
                        chiefs = chiefs,
                        send = { items, note, target, progress ->
                            val api = graph.stashApiForHost(target?.hostKey)
                            stashAll(api, intake, items, note, target, progress)
                            graph.stashStore.changed()
                        },
                        onDone = ::finish,
                    )
                }
            }
        }
    }
}
