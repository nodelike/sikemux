package com.nodelike.sikemux.app

import com.nodelike.sikemux.voice.DictationPhase
import com.nodelike.sikemux.voice.DictationSession
import com.nodelike.sikemux.voice.DictationTarget
import com.nodelike.sikemux.voice.VoiceCallPhase
import com.nodelike.sikemux.voice.VoiceCallSession
import com.nodelike.sikemux.voice.VoiceCaptionLine
import com.nodelike.sikemux.voice.VoiceUiState

/** Voice caught mid-use on the scene's chat, which no microphone or core is needed for. */
internal object ShowcaseVoice {
    // How loud a recorded sentence is, one level for each 200 ms the microphone reports, held as bars pass.
    private val SENTENCE =
        listOf(.02f, .74f, .11f, .84f, .55f, .67f, .27f, .02f, .02f, .52f, .64f, .65f, .57f, .35f, .61f, .39f)
    val SPEECH = List(64) { SENTENCE[(it * 55 / 200) % SENTENCE.size] }

    // The scene's voice, spoken into the composer of the screen it opens on.
    fun scene(
        name: String?,
        target: DictationTarget?,
    ): VoiceUiState? {
        val call = target?.agentId?.let { call(target.core, it) }
        return when (name) {
            "dictation", "new_chat_dictation", "artifact_dictation", "ask_dictation" ->
                target?.let { VoiceUiState(dictation = dictation(it)) }
            "voice_call" -> call?.let { VoiceUiState(call = it) }
            "voice_call_minimized" ->
                call?.let { VoiceUiState(call = it.copy(phase = VoiceCallPhase.LISTENING, minimized = true)) }
            "voice_settings", "voice_settings_hyperos", "voice_settings_hyperos_blocked" ->
                VoiceUiState(settingsOpen = true)
            else -> null
        }
    }

    private fun dictation(target: DictationTarget) =
        DictationSession(
            phase = DictationPhase.LISTENING,
            target = target,
            elapsedSec = 12,
            levels = SPEECH,
            transcript = "Check PR #389 and ping @Suzi when the mobile checks turn green",
        )

    private fun call(
        core: String,
        agentId: String,
    ) = VoiceCallSession(
        phase = VoiceCallPhase.SPEAKING,
        core = core,
        agentId = agentId,
        hostName = "Studio",
        elapsedSec = 74,
        rmsLevel = .55f,
        captions =
            listOf(
                VoiceCaptionLine("1", "You", "How is PR #389 looking?", isUser = true),
                VoiceCaptionLine("2", "@Chief", "Mac and web are green. The Android build is on its last step.", false),
            ),
    )
}
