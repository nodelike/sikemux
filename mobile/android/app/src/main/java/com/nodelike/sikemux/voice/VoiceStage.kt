package com.nodelike.sikemux.voice

import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.getValue

/** A showcase scene's voice, drawn in place of the live one. */
val LocalVoiceStage = compositionLocalOf<VoiceUiState?> { null }

@Composable
fun VoiceStore.shown(): VoiceUiState {
    val live by state.collectAsState()
    return LocalVoiceStage.current ?: live
}
