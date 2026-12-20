package com.nodelike.sikemux.chat.voice

import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

// Speaking into a draft: the words heard so far follow what was already written, Done keeps them and Cancel puts
// the draft back as it was before the mic was tapped.
@Stable
class Dictation(
    private val engine: VoiceInputEngine,
    private val read: () -> String,
    private val write: (String) -> Unit,
    private val onProblem: (String) -> Unit,
) {
    var state by mutableStateOf<VoiceInputState>(VoiceInputState.Idle)
        private set

    val available: Boolean get() = engine.available

    val listening: Boolean get() = state is VoiceInputState.Listening

    private var before: String? = null
    private var spoken = ""

    fun start() {
        if (before != null) return
        before = read()
        spoken = ""
        state = VoiceInputState.Listening("", 0f)
        engine.start(::onState)
    }

    fun done() {
        if (before == null) return
        engine.stop()
    }

    fun cancel() {
        val draft = before ?: return
        end()
        engine.cancel()
        write(draft)
    }

    fun release() {
        end()
        engine.release()
    }

    internal fun onState(next: VoiceInputState) {
        val draft = before ?: return
        when (next) {
            is VoiceInputState.Listening -> {
                if (next.partialText != spoken) {
                    spoken = next.partialText
                    write(Transcript.join(draft, spoken))
                }
                state = next
            }
            VoiceInputState.Idle -> end()
            is VoiceInputState.Error -> {
                end()
                onProblem(next.message)
            }
        }
    }

    private fun end() {
        before = null
        spoken = ""
        state = VoiceInputState.Idle
    }
}
