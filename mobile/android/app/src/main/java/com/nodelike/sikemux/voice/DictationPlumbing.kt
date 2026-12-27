package com.nodelike.sikemux.voice

import android.content.Context
import androidx.compose.runtime.Stable
import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.PairedDevice

/** Where quick dictation goes and how it gets there, shared by the sheet, tile, widget and settings. */
@Stable
class DictationPlumbing(
    context: Context,
    private val hub: Hub,
    val voiceStore: VoiceStore,
    val targetPrefs: DictationTargetPrefs = DictationTargetPrefs(context),
    val oemStore: OemDictationStore = OemDictationStore(context),
) {
    fun resolveTarget(request: DictateRequest? = null): ResolvedDictationTarget? =
        resolveDictationTarget(
            request = request,
            hosts = hosts(),
            pinned = targetPrefs.getPinnedProject(),
            lastOpen = targetPrefs.getLastOpenProject(),
        )

    /**
     * The target to start listening for right now. After a cold start no host has sent its projects yet,
     * so the project asked for is taken on trust and named once its host answers.
     */
    fun startTarget(request: DictateRequest?): ResolvedDictationTarget? {
        val wanted = wantedProject(request)
        val hosts = hosts()
        val answered = hosts.any { (device, view) -> device.core == wanted?.core && view != null }
        val known = hosts.isEmpty() || hosts.any { (device, _) -> device.allows(wanted?.core) }
        if (wanted != null && !answered && known) return wanted.unanswered(hosts)
        return resolveTarget(request) ?: firstUnanswered(hosts)
    }

    fun projects(): List<ResolvedDictationTarget> = dictationProjects(hosts())

    suspend fun ensureChiefAgentId(target: ResolvedDictationTarget): Result<String> {
        target.chiefAgentId?.takeIf(String::isNotBlank)?.let { return Result.success(it) }
        val conn =
            hub.live(target.core).connection?.takeIf { it.isOpen() }
                ?: return Result.failure(IllegalStateException("Host is offline."))
        return openOrCreateChiefChat(target, conn)
    }

    fun clearOnSignOut() {
        targetPrefs.clearAll()
    }

    private fun hosts(): List<Pair<PairedDevice, DeviceView?>> {
        val snapshots = hub.snapshots.value
        return hub.paired.value.devices.map { device -> device to snapshots[device.core]?.view }
    }

    private fun wantedProject(request: DictateRequest?): PinnedDictationProject? {
        val core = request?.core?.takeIf(String::isNotBlank)
        val project = request?.project?.takeIf(String::isNotBlank)
        return when {
            core != null && project != null -> PinnedDictationProject(core, project)
            core != null || project != null -> null
            else ->
                targetPrefs.getPinnedProject()
                    ?: targetPrefs.getLastOpenProject()?.let { (last, id) -> PinnedDictationProject(last, id) }
        }
    }

    private fun PairedDevice.allows(wanted: String?): Boolean = core == wanted && access == DeviceAccess.FULL

    private fun PinnedDictationProject.unanswered(hosts: List<Pair<PairedDevice, DeviceView?>>) =
        ResolvedDictationTarget(
            core = core,
            hostName = hosts.firstOrNull { it.first.core == core }?.first?.displayName.orEmpty(),
            projectId = projectId,
            projectName = projectName.orEmpty(),
            chiefAgentId = null,
            source = DictationTargetSource.PINNED_DEFAULT,
        )

    private fun firstUnanswered(hosts: List<Pair<PairedDevice, DeviceView?>>): ResolvedDictationTarget? =
        hosts
            .filter { (_, view) -> view == null }
            .map { it.first }
            .filter { it.access == DeviceAccess.FULL }
            .maxByOrNull { it.lastSeen ?: 0L }
            ?.let { device ->
                PinnedDictationProject(device.core, device.project.orEmpty()).unanswered(hosts)
            }
}
