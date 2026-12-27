package com.nodelike.sikemux.dictate

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.voice.DictationPhase
import com.nodelike.sikemux.voice.DictationSession
import com.nodelike.sikemux.voice.DictationTarget
import com.nodelike.sikemux.voice.ResolvedDictationTarget
import com.nodelike.sikemux.voice.VoiceUiState

sealed interface DictateStep {
    data object Starting : DictateStep

    data class NeedsMic(
        val denied: Boolean,
    ) : DictateStep

    data object NoHost : DictateStep

    data object Recording : DictateStep

    data object Finishing : DictateStep

    data object HostAway : DictateStep

    data object AwaitingUnlock : DictateStep

    data object OpeningChat : DictateStep

    data class ChatFailed(
        val reason: String,
    ) : DictateStep

    data class Ended(
        val reason: String?,
    ) : DictateStep
}

/** Whether the microphone or the write-up is still at work, so the screen should not sleep. */
internal val DictateStep.hearing: Boolean
    get() = this == DictateStep.Starting || this == DictateStep.Recording || this == DictateStep.Finishing

@Immutable
data class DictateUiState(
    val step: DictateStep = DictateStep.Starting,
    val hidden: Boolean = true,
    val target: ResolvedDictationTarget? = null,
    val projects: List<ResolvedDictationTarget> = emptyList(),
    val session: DictationSession = DictationSession(),
) {
    val canRetarget: Boolean
        get() = !hidden && (step == DictateStep.Recording || step == DictateStep.HostAway)

    /** Words or sound that closing the sheet would lose. */
    val holdsWords: Boolean
        get() =
            when (step) {
                DictateStep.Finishing, DictateStep.HostAway, DictateStep.AwaitingUnlock, DictateStep.OpeningChat -> true
                is DictateStep.ChatFailed -> true
                else -> false
            }
}

/** What the sheet remembers on its own, beside what the voice store is hearing. */
@Immutable
internal data class DictateProgress(
    val mic: MicAccess = MicAccess.Unknown,
    val started: Boolean = false,
    val noHost: Boolean = false,
    val phoneLocked: Boolean = true,
    val appLocked: Boolean = true,
    val heardText: String? = null,
    val chatProblem: String? = null,
    val target: ResolvedDictationTarget? = null,
)

internal enum class MicAccess { Unknown, Allowed, Missing, Denied }

internal fun DictateProgress.step(voice: VoiceUiState): DictateStep {
    val session = voice.dictation
    return when {
        heardText != null && phoneLocked -> DictateStep.AwaitingUnlock
        heardText != null && chatProblem != null -> DictateStep.ChatFailed(chatProblem)
        heardText != null -> DictateStep.OpeningChat
        mic == MicAccess.Missing || mic == MicAccess.Denied -> DictateStep.NeedsMic(denied = mic == MicAccess.Denied)
        noHost -> DictateStep.NoHost
        !started -> DictateStep.Starting
        !session.isQuick() -> if (session.active) DictateStep.Starting else DictateStep.Ended(voice.quickNotice())
        session.phase == DictationPhase.LISTENING -> DictateStep.Recording
        session.phase == DictationPhase.CLEANING -> DictateStep.Finishing
        session.hasRetryPending -> DictateStep.HostAway
        else -> DictateStep.Ended(voice.quickNotice())
    }
}

internal fun DictationSession.isQuick(): Boolean = target?.isQuick() == true

private fun VoiceUiState.quickNotice(): String? = notice?.takeIf { it.target == null || it.target.isQuick() }?.message

private fun DictationTarget.isQuick(): Boolean = composer == DictationTarget.quick(core, project).composer
