package com.nodelike.sikemux.dictate

import android.content.Context
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.Stable
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.lock.LockStore
import com.nodelike.sikemux.voice.DictationPlumbing
import com.nodelike.sikemux.voice.HostTheme
import com.nodelike.sikemux.voice.OemDictationState
import com.nodelike.sikemux.voice.PendingDictationDraft

/** What quick dictation needs from the app, which may not have a screen open. */
interface DictateGraph {
    val dictateDeps: DictateDeps
}

@Stable
class DictateDeps(
    val plumbing: DictationPlumbing,
    val hub: Hub,
    val lockStore: LockStore,
    val hostTheme: HostTheme,
    val holdHosts: (holder: Any, held: Boolean) -> Unit,
    val handOff: (PendingDictationDraft) -> Unit,
    val openApp: (Context) -> Unit,
    val stage: () -> DictateStage?,
)

/** A moment of quick dictation held still for a picture. */
@Immutable
data class DictateStage(
    val sheet: DictateUiState? = null,
    val oem: OemDictationState? = null,
    val blockedBanner: Boolean = false,
)
