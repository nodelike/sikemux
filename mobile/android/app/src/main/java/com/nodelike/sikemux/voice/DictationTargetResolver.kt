package com.nodelike.sikemux.voice

import android.content.Context
import android.content.SharedPreferences
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.Stable
import androidx.core.content.edit
import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.HostCalls
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.OpenChiefParams
import com.nodelike.sikemux.core.PairedDevice
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.ProjectInfo
import com.nodelike.sikemux.core.WireJson
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import uniffi.sikemux_mobile.ConnectionInterface

/**
 * Inbound request parsed from `sikemux://dictate` or a launcher entry point (tile, widget, shortcut).
 */
@Immutable
data class DictateRequest(
    val core: String? = null,
    val project: String? = null,
    val source: String? = null,
    val requestId: Long = System.nanoTime(),
)

/**
 * Transcript handed off to a `@Chief` chat composer: appended non-destructively, never auto-sent.
 */
@Immutable
data class PendingDictationDraft(
    val core: String,
    val agentId: String,
    val project: String? = null,
    val text: String,
)

@Immutable
data class PinnedDictationProject(
    val core: String,
    val projectId: String,
    val projectName: String? = null,
)

@Immutable
enum class DictationTargetSource {
    EXPLICIT,
    PINNED_DEFAULT,
    LAST_OPEN_PROJECT,
    MOST_RECENT_CHIEF,
    FALLBACK_PROJECT,
}

@Immutable
data class ResolvedDictationTarget(
    val core: String,
    val hostName: String,
    val projectId: String,
    val projectName: String,
    val chiefAgentId: String?,
    val spaceId: String? = null,
    val isSpaceHome: Boolean = false,
    val source: DictationTargetSource,
) {
    fun toDictationTarget(): DictationTarget =
        DictationTarget.quick(core = core, project = projectId, agentId = chiefAgentId)
}

@Stable
class DictationTargetPrefs internal constructor(
    private val prefs: SharedPreferences,
) {
    constructor(context: Context) : this(
        context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE),
    )

    fun getPinnedProject(): PinnedDictationProject? {
        val core = prefs.getString(KEY_PINNED_CORE, null)?.takeIf(String::isNotBlank) ?: return null
        val projectId = prefs.getString(KEY_PINNED_PROJECT, null)?.takeIf(String::isNotBlank) ?: return null
        val projectName = prefs.getString(KEY_PINNED_NAME, null)?.takeIf(String::isNotBlank)
        return PinnedDictationProject(core = core, projectId = projectId, projectName = projectName)
    }

    fun setPinnedProject(project: PinnedDictationProject) {
        prefs.edit {
            putString(KEY_PINNED_CORE, project.core)
            putString(KEY_PINNED_PROJECT, project.projectId)
            putString(KEY_PINNED_NAME, project.projectName)
        }
    }

    fun clearPinnedProject() {
        prefs.edit {
            remove(KEY_PINNED_CORE)
            remove(KEY_PINNED_PROJECT)
            remove(KEY_PINNED_NAME)
        }
    }

    fun noteOpenProject(
        core: String,
        projectId: String?,
    ) {
        val clean = projectId?.trim()?.takeIf(String::isNotEmpty) ?: return
        if (core.isBlank()) return
        prefs.edit {
            putString(KEY_LAST_CORE, core)
            putString(KEY_LAST_PROJECT, clean)
        }
    }

    fun getLastOpenProject(): Pair<String, String>? {
        val core = prefs.getString(KEY_LAST_CORE, null)?.takeIf(String::isNotBlank) ?: return null
        val projectId = prefs.getString(KEY_LAST_PROJECT, null)?.takeIf(String::isNotBlank) ?: return null
        return core to projectId
    }

    fun clearAll() {
        prefs.edit { clear() }
    }

    private companion object {
        const val PREFS_NAME = "sikemux-dictation-targets"
        const val KEY_PINNED_CORE = "pinned_core"
        const val KEY_PINNED_PROJECT = "pinned_project"
        const val KEY_PINNED_NAME = "pinned_name"
        const val KEY_LAST_CORE = "last_open_core"
        const val KEY_LAST_PROJECT = "last_open_project"
    }
}

private data class ProjectCandidate(
    val core: String,
    val hostName: String,
    val projectId: String,
    val projectName: String,
    val chiefAgentId: String?,
    val spaceId: String?,
    val isSpaceHome: Boolean,
    val activeAt: Long,
    val hasChief: Boolean,
) {
    fun toResolved(source: DictationTargetSource): ResolvedDictationTarget =
        ResolvedDictationTarget(
            core = core,
            hostName = hostName,
            projectId = projectId,
            projectName = projectName,
            chiefAgentId = chiefAgentId,
            spaceId = spaceId,
            isSpaceHome = isSpaceHome,
            source = source,
        )
}

/**
 * Org-agnostic dictation target resolver:
 * (1) explicit param -> (2) persisted pinned default project -> (3) lastOpenProject ->
 * (4) most recently active full-access project `@Chief` (falling back to any full-access project).
 */
fun resolveDictationTarget(
    request: DictateRequest?,
    hosts: List<Pair<PairedDevice, DeviceView?>>,
    pinned: PinnedDictationProject?,
    lastOpen: Pair<String, String>?,
): ResolvedDictationTarget? {
    val candidates = collectFullAccessCandidates(hosts)
    if (candidates.isEmpty()) return null
    val fallbackLastOpen = lastOpen ?: inferLastOpenFromDevices(hosts)

    resolveExplicitCandidate(request, candidates, pinned, fallbackLastOpen)?.let { return it }
    pinned?.let { pin ->
        matchCandidate(candidates, pin.core, pin.projectId)
            ?.let { return it.toResolved(DictationTargetSource.PINNED_DEFAULT) }
    }
    fallbackLastOpen?.let { (core, projectId) ->
        matchCandidate(candidates, core, projectId)
            ?.let { return it.toResolved(DictationTargetSource.LAST_OPEN_PROJECT) }
    }
    val best = candidates.first()
    val source = if (best.hasChief) DictationTargetSource.MOST_RECENT_CHIEF else DictationTargetSource.FALLBACK_PROJECT
    return best.toResolved(source)
}

private fun resolveExplicitCandidate(
    request: DictateRequest?,
    candidates: List<ProjectCandidate>,
    pinned: PinnedDictationProject?,
    lastOpen: Pair<String, String>?,
): ResolvedDictationTarget? {
    val explicitCore = request?.core?.trim()?.takeIf(String::isNotEmpty)
    val explicitProject = request?.project?.trim()?.takeIf(String::isNotEmpty)
    if (explicitCore == null && explicitProject == null) return null

    if (explicitCore != null && explicitProject != null) {
        return matchCandidate(candidates, explicitCore, explicitProject)
            ?.toResolved(DictationTargetSource.EXPLICIT)
    }
    if (explicitProject != null) {
        val matching = candidates.filter { it.matchesProject(explicitProject) }
        val chosen =
            matching.firstOrNull { it.core == pinned?.core }
                ?: matching.firstOrNull { it.core == lastOpen?.first }
                ?: matching.firstOrNull()
        return chosen?.toResolved(DictationTargetSource.EXPLICIT)
    }
    val onCore = candidates.filter { it.core == explicitCore }
    if (onCore.isEmpty()) return null
    val chosen =
        pinned
            ?.takeIf { it.core == explicitCore }
            ?.let { pin -> onCore.firstOrNull { it.matchesProject(pin.projectId) } }
            ?: lastOpen?.takeIf { it.first == explicitCore }?.let { last ->
                onCore.firstOrNull { it.matchesProject(last.second) }
            }
            ?: onCore.first()
    return chosen.toResolved(DictationTargetSource.EXPLICIT)
}

private fun matchCandidate(
    candidates: List<ProjectCandidate>,
    core: String,
    projectKey: String,
): ProjectCandidate? = candidates.firstOrNull { it.core == core && it.matchesProject(projectKey) }

private fun ProjectCandidate.matchesProject(key: String): Boolean =
    projectId == key || projectName.equals(key, ignoreCase = true)

private fun inferLastOpenFromDevices(hosts: List<Pair<PairedDevice, DeviceView?>>): Pair<String, String>? =
    hosts
        .filter { (device, _) -> device.access == DeviceAccess.FULL && !device.project.isNullOrBlank() }
        .maxByOrNull { (device, _) -> device.lastSeen ?: 0L }
        ?.let { (device, _) -> device.core to device.project.orEmpty() }

private fun collectFullAccessCandidates(hosts: List<Pair<PairedDevice, DeviceView?>>): List<ProjectCandidate> {
    val result = ArrayList<ProjectCandidate>()
    for ((device, view) in hosts) {
        if (device.access != DeviceAccess.FULL || view == null) continue
        val seen = HashSet<String>()
        for (target in view.chiefTargets.orEmpty()) {
            seen += target.projectId
            val proj = view.workspace.projects.firstOrNull { it.id == target.projectId }
            result +=
                ProjectCandidate(
                    core = device.core,
                    hostName = device.displayName,
                    projectId = target.projectId,
                    projectName = target.project.ifBlank { proj?.name ?: target.projectId },
                    chiefAgentId = target.chatId.takeIf(String::isNotBlank),
                    spaceId = proj?.space,
                    isSpaceHome = proj?.spaceHome == true,
                    activeAt = target.activeAt,
                    hasChief = target.chatId.isNotBlank(),
                )
        }
        for (project in view.workspace.projects) {
            if (!seen.add(project.id)) continue
            result += candidateFromProject(device, view, project)
        }
    }
    return result.sortedWith(
        compareByDescending<ProjectCandidate> { it.hasChief }
            .thenByDescending { it.activeAt }
            .thenBy { it.projectName.lowercase() },
    )
}

private fun candidateFromProject(
    device: PairedDevice,
    view: DeviceView,
    project: ProjectInfo,
): ProjectCandidate {
    val chiefId =
        project.chief?.takeIf(String::isNotBlank)
            ?: view.inbox.agents.firstOrNull { it.chief == true && it.project == project.id }?.agentId
    val activeAt =
        view.inbox.agents.firstOrNull { it.agentId == chiefId }?.activeAt
            ?: view.chats.firstOrNull { it.agentId == chiefId }?.activeAt
            ?: 0L
    return ProjectCandidate(
        core = device.core,
        hostName = device.displayName,
        projectId = project.id,
        projectName = project.name.ifBlank { project.id },
        chiefAgentId = chiefId,
        spaceId = project.space,
        isSpaceHome = project.spaceHome == true,
        activeAt = activeAt,
        hasChief = chiefId != null,
    )
}

/**
 * Resolves an existing `@Chief` agent id or asks the host to open/create one via `openChief`
 * (or `openSpaceChief` for a Space home project).
 */
suspend fun openOrCreateChiefChat(
    target: ResolvedDictationTarget,
    connection: ConnectionInterface,
    ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
): Result<String> {
    target.chiefAgentId?.takeIf(String::isNotBlank)?.let { return Result.success(it) }
    val spaceId = target.spaceId?.takeIf { target.isSpaceHome && it.isNotBlank() }
    if (spaceId != null) {
        return withContext(ioDispatcher) {
            runCatching {
                val params = buildJsonObject { put("space", JsonPrimitive(spaceId)) }.toString()
                val raw = connection.call("openSpaceChief", params)
                val obj = WireJson.parseToJsonElement(raw).jsonObject
                obj["agentId"]?.jsonPrimitive?.contentOrNull?.takeIf(String::isNotBlank)
                    ?: error("Host returned an empty space @Chief agent id.")
            }
        }
    }
    return runCatching {
        HostCalls.invoke(
            connection = connection,
            spec = PhoneCall.OpenChief,
            params = OpenChiefParams(project = target.projectId),
            dispatcher = ioDispatcher,
        ).agentId
    }
}

/**
 * Convenience seam combining `Hub`, `VoiceStore`, `DictationTargetPrefs`, and `OemDictationStore`
 * for PR 2 (`DictateActivity`, widgets, tiles, Settings) without bloating `AppContainer`.
 */
@Stable
class DictationPlumbing(
    context: Context,
    private val hub: Hub,
    val voiceStore: VoiceStore,
    val targetPrefs: DictationTargetPrefs = DictationTargetPrefs(context),
    val oemStore: OemDictationStore = OemDictationStore(context),
) {
    fun resolveTarget(request: DictateRequest? = null): ResolvedDictationTarget? {
        val snapshots = hub.snapshots.value
        val hosts = hub.paired.value.devices.map { device -> device to snapshots[device.core]?.view }
        return resolveDictationTarget(
            request = request,
            hosts = hosts,
            pinned = targetPrefs.getPinnedProject(),
            lastOpen = targetPrefs.getLastOpenProject(),
        )
    }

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
}
