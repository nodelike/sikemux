package com.nodelike.sikemux.app

import com.nodelike.sikemux.core.ShowcaseWorld
import com.nodelike.sikemux.dictate.DictateStage
import com.nodelike.sikemux.dictate.DictateStep
import com.nodelike.sikemux.dictate.DictateUiState
import com.nodelike.sikemux.voice.DictationPhase
import com.nodelike.sikemux.voice.DictationSession
import com.nodelike.sikemux.voice.DictationTargetSource
import com.nodelike.sikemux.voice.HyperOsInfo
import com.nodelike.sikemux.voice.OemDictationProfile
import com.nodelike.sikemux.voice.OemDictationState
import com.nodelike.sikemux.voice.OemFamily
import com.nodelike.sikemux.voice.ResolvedDictationTarget

/** Quick dictation held still for pictures. */
internal object ShowcaseDictate {
    private val target =
        ResolvedDictationTarget(
            core = ShowcaseWorld.STUDIO_CORE,
            hostName = "Studio",
            projectId = "proj-sikemux",
            projectName = "sikemux",
            chiefAgentId = ShowcaseHarness.CHAT_CHIEF,
            source = DictationTargetSource.PINNED_DEFAULT,
        )
    private val heard =
        DictationSession(
            phase = DictationPhase.LISTENING,
            target = target.toDictationTarget(),
            elapsedSec = 14,
            levels = ShowcaseVoice.SPEECH,
            transcript = "Check why the nightly build got slower this week and put the three worst steps at the top",
        )

    fun scene(name: String?): DictateStage? =
        when (name) {
            "dictate" -> sheet(DictateStep.Recording, heard)
            "dictate_connecting" ->
                sheet(DictateStep.Recording, heard.copy(transcript = "", connectingHost = true, elapsedSec = 3))
            "dictate_locked" -> sheet(DictateStep.Recording, heard, hidden = true)
            "dictate_unlock" -> sheet(DictateStep.AwaitingUnlock, DictationSession(), hidden = true)
            "dictate_host_away" -> sheet(DictateStep.HostAway, heard.copy(phase = DictationPhase.RETRY_PENDING))
            "voice_settings" -> DictateStage(oem = phone(OemFamily.PIXEL))
            "voice_settings_hyperos" -> DictateStage(oem = phone(OemFamily.XIAOMI_HYPEROS))
            "voice_settings_hyperos_blocked" ->
                DictateStage(oem = phone(OemFamily.XIAOMI_HYPEROS).copy(lockedTileSilentlyDropped = true))
            else -> null
        }

    private fun sheet(
        step: DictateStep,
        session: DictationSession,
        hidden: Boolean = false,
    ) = DictateStage(
        sheet =
            DictateUiState(
                step = step,
                hidden = hidden,
                target = target,
                projects = listOf(target),
                session = session,
            ),
    )

    private fun phone(family: OemFamily) =
        OemDictationState(
            profile =
                OemDictationProfile(
                    family = family,
                    hyperOs = HyperOsInfo(isXiaomiFamily = family == OemFamily.XIAOMI_HYPEROS),
                ),
            batteryUnrestricted = true,
        )
}
