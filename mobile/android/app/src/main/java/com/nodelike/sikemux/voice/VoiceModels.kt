package com.nodelike.sikemux.voice

import androidx.compose.runtime.Immutable

enum class VoiceEngineChoice(
    val wireValue: String,
    val title: String,
    val detail: String,
) {
    AUTO("auto", "Auto", "Uses cloud when online, offline engine when disconnected."),
    CLOUD("cloud", "Cloud", "Lowest latency and best accuracy when online."),
    OFFLINE("offline", "Offline", "Runs locally on the host with zero cloud traffic."),
    ;

    companion object {
        fun fromWire(value: String?): VoiceEngineChoice =
            entries.firstOrNull { it.wireValue.equals(value, ignoreCase = true) } ?: AUTO
    }
}

enum class VoiceSpeakingStyle(
    val wireValue: String,
    val title: String,
) {
    CALM("calm", "Calm"),
    BRIGHT("bright", "Bright"),
    WARM("warm", "Warm"),
    ;

    companion object {
        fun fromWire(value: String?): VoiceSpeakingStyle =
            entries.firstOrNull { it.wireValue.equals(value, ignoreCase = true) } ?: CALM
    }
}

@Immutable
data class VoiceConfig(
    val engine: VoiceEngineChoice = VoiceEngineChoice.AUTO,
    val speakingVoice: VoiceSpeakingStyle = VoiceSpeakingStyle.CALM,
    val defaultAgent: String = "@Chief",
    val cleanupDictation: Boolean = true,
    val liveCaptions: Boolean = true,
    val saveCallsToChat: Boolean = true,
    val coreSynced: Boolean = false,
)

enum class DictationPhase {
    IDLE,
    LISTENING,
    CLEANING,
    RETRY_PENDING,
}

@Immutable
data class PendingRetryDictation(
    val target: DictationTarget,
    val bufferedBytes: Int,
    val durationMs: Int,
    val reason: String,
    val refused: Boolean = false,
)

/**
 * The composer the spoken words go to, and the agent or project whose names the host listens for.
 * A chat that has not started has a project but no agent yet.
 */
@Immutable
data class DictationTarget(
    val core: String,
    val composer: String,
    val agentId: String? = null,
    val project: String? = null,
) {
    fun sameComposer(other: DictationTarget): Boolean = core == other.core && composer == other.composer

    companion object {
        fun chat(
            core: String,
            agentId: String,
        ) = DictationTarget(core, "chat:$agentId", agentId = agentId)

        fun newChat(
            core: String,
            project: String?,
        ) = DictationTarget(core, "new", project = project)

        fun artifact(
            core: String,
            key: String,
            agentId: String?,
        ) = DictationTarget(core, "artifact:$key", agentId = agentId)

        fun ask(
            core: String,
            callId: String,
            agentId: String?,
        ) = DictationTarget(core, "ask:$callId", agentId = agentId)

        fun quick(
            core: String,
            project: String?,
            agentId: String? = null,
        ) = DictationTarget(core, "quick", agentId = agentId, project = project)
    }
}

@Immutable
data class DictationSession(
    val phase: DictationPhase = DictationPhase.IDLE,
    val sessionId: String? = null,
    val target: DictationTarget? = null,
    val elapsedSec: Int = 0,
    val levels: List<Float> = emptyList(),
    val transcript: String = "",
    val connectingHost: Boolean = false,
    val bufferedBytes: Int = 0,
    val bufferedDurationMs: Int = 0,
    val bufferTruncated: Boolean = false,
    val retryPending: PendingRetryDictation? = null,
) {
    val active: Boolean
        get() = phase == DictationPhase.LISTENING || phase == DictationPhase.CLEANING

    val hasRetryPending: Boolean
        get() = phase == DictationPhase.RETRY_PENDING && retryPending != null
}

enum class VoiceCallPhase {
    IDLE,
    CONNECTING,
    LISTENING,
    THINKING,
    SPEAKING,
    BARGE_IN,
    MUTED,
}

@Immutable
data class VoiceCaptionLine(
    val id: String,
    val speaker: String,
    val text: String,
    val isUser: Boolean,
)

@Immutable
data class VoiceCallSession(
    val phase: VoiceCallPhase = VoiceCallPhase.IDLE,
    val sessionId: String? = null,
    val core: String? = null,
    val agentId: String? = null,
    val agentLabel: String = "@Chief",
    val hostName: String = "Host",
    val minimized: Boolean = false,
    val muted: Boolean = false,
    val captionsVisible: Boolean = true,
    val elapsedSec: Int = 0,
    val rmsLevel: Float = 0f,
    val thinkingStatus: String? = null,
    val captions: List<VoiceCaptionLine> = emptyList(),
) {
    val active: Boolean
        get() = phase != VoiceCallPhase.IDLE

    val statusLabel: String
        get() =
            when (phase) {
                VoiceCallPhase.IDLE -> "Idle"
                VoiceCallPhase.CONNECTING -> "Connecting..."
                VoiceCallPhase.LISTENING -> "Listening"
                VoiceCallPhase.THINKING -> "Thinking"
                VoiceCallPhase.SPEAKING -> "Speaking"
                VoiceCallPhase.BARGE_IN -> "Listening..."
                VoiceCallPhase.MUTED -> "Muted"
            }

    val hintLabel: String
        get() =
            when (phase) {
                VoiceCallPhase.SPEAKING -> "Tap orb to interrupt"
                VoiceCallPhase.THINKING -> "Tap orb to interrupt"
                VoiceCallPhase.MUTED -> "Microphone muted"
                VoiceCallPhase.LISTENING, VoiceCallPhase.BARGE_IN -> "Speak naturally"
                VoiceCallPhase.CONNECTING -> "Starting voice session"
                VoiceCallPhase.IDLE -> ""
            }
}

@Immutable
data class VoiceNotice(
    val message: String,
    val isWarning: Boolean = true,
    val target: DictationTarget? = null,
)

@Immutable
data class VoiceUiState(
    val config: VoiceConfig = VoiceConfig(),
    val dictation: DictationSession = DictationSession(),
    val call: VoiceCallSession = VoiceCallSession(),
    val notice: VoiceNotice? = null,
    val settingsOpen: Boolean = false,
    val coreVoiceSupported: Boolean = true,
) {
    val keepsScreenAwake: Boolean
        get() = dictation.phase == DictationPhase.LISTENING || call.active
}

internal fun formatVoiceElapsed(seconds: Int): String {
    val safe = seconds.coerceAtLeast(0)
    val mins = safe / SECONDS_PER_MINUTE
    val secs = safe % SECONDS_PER_MINUTE
    return "%d:%02d".format(mins, secs)
}

private const val SECONDS_PER_MINUTE = 60
