package com.nodelike.sikemux.notify

import android.content.Context
import androidx.compose.runtime.Immutable
import androidx.core.content.edit
import com.nodelike.sikemux.asks.waiting
import com.nodelike.sikemux.core.ActivityGlance
import com.nodelike.sikemux.core.AgentGroup
import com.nodelike.sikemux.core.AgentShown
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.InboxTier
import com.nodelike.sikemux.core.PairedDevice
import com.nodelike.sikemux.core.RemoteAgent
import com.nodelike.sikemux.core.WireJson
import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException

@Immutable
data class LiveAgentsState(
    val title: String,
    val text: String,
    val subText: String?,
    val shortText: String,
    val url: String?,
    val actionLabel: String,
    val actionUrl: String?,
    val needed: Int,
    val working: Int,
    val done: Int,
    val updatedAt: Long,
)

@Serializable
internal data class LiveAgentDetail(
    val agentId: String,
    val name: String? = null,
    val title: String = "",
    val project: String? = null,
    val needsYou: Boolean = false,
    val askSummary: String? = null,
    val callId: String? = null,
)

@Serializable
internal data class StoredGlance(
    val glance: ActivityGlance,
    val at: Long,
    val agents: List<LiveAgentDetail> = emptyList(),
)

private data class ActiveRow(
    val agentId: String,
    val name: String?,
    val chief: Boolean,
    val title: String,
    val titled: Boolean,
    val group: AgentGroup,
    val projectName: String?,
    val activeAt: Long?,
    val startedAt: Long?,
) {
    fun displayName(): String? = name?.cleanInline() ?: if (chief) "Chief" else null
}

fun parseGlance(plaintext: String): ActivityGlance? =
    try {
        WireJson.decodeFromString(ActivityGlance.serializer(), plaintext)
    } catch (_: SerializationException) {
        null
    } catch (_: IllegalArgumentException) {
        null
    }

val ActivityGlance.isActive: Boolean
    get() = needed > 0L || working > 0L

class LiveAgents(
    context: Context,
) {
    private val prefs = context.getSharedPreferences(FILE, Context.MODE_PRIVATE)

    fun rememberHosts(devices: List<PairedDevice>) =
        synchronized(LOCK) {
            prefs.edit {
                devices.forEach { device -> putString(NAME + device.core, device.displayName) }
            }
        }

    fun update(
        host: String,
        glance: ActivityGlance,
        now: Long = System.currentTimeMillis(),
    ): LiveAgentsState? = updateInternal(host, glance, emptyList(), now)

    fun update(
        host: String,
        view: DeviceView,
        now: Long = System.currentTimeMillis(),
    ): LiveAgentsState? {
        val glance = view.inbox.glance ?: return current(now)
        val details = if (glance.isActive) extractLiveDetails(view) else emptyList()
        return updateInternal(host, glance, details, now)
    }

    private fun updateInternal(
        host: String,
        glance: ActivityGlance,
        details: List<LiveAgentDetail>,
        now: Long,
    ): LiveAgentsState? =
        synchronized(LOCK) {
            prefs.edit {
                if (glance.isActive) {
                    val stored = StoredGlance(glance = glance, at = now, agents = details)
                    val encoded = WireJson.encodeToString(StoredGlance.serializer(), stored)
                    putString(GLANCE + host, encoded)
                } else {
                    remove(GLANCE + host)
                }
            }
            currentLocked(now)
        }

    fun remove(
        host: String,
        now: Long = System.currentTimeMillis(),
    ): LiveAgentsState? =
        synchronized(LOCK) {
            prefs.edit { remove(GLANCE + host) }
            currentLocked(now)
        }

    fun current(now: Long = System.currentTimeMillis()): LiveAgentsState? =
        synchronized(LOCK) {
            currentLocked(now)
        }

    fun clear() =
        synchronized(LOCK) {
            val staleKeys = prefs.all.keys.filter { it.startsWith(GLANCE) }
            if (staleKeys.isNotEmpty()) {
                prefs.edit { staleKeys.forEach(::remove) }
            }
        }

    fun forget() =
        synchronized(LOCK) {
            prefs.edit { clear() }
        }

    private fun currentLocked(now: Long): LiveAgentsState? {
        val expired = mutableListOf<String>()
        val entries = mutableListOf<Pair<String, StoredGlance>>()
        val names = mutableMapOf<String, String>()
        for ((key, value) in prefs.all) {
            if (value !is String) continue
            when {
                key.startsWith(NAME) -> names[key.removePrefix(NAME)] = value
                key.startsWith(GLANCE) -> {
                    val host = key.removePrefix(GLANCE)
                    val stored = decodeStored(value)
                    if (stored == null || !stored.glance.isActive || now - stored.at > STALE_MS) {
                        expired.add(key)
                    } else {
                        entries.add(host to stored)
                    }
                }
            }
        }
        if (expired.isNotEmpty()) {
            prefs.edit { expired.forEach(::remove) }
        }
        return aggregateLiveAgents(entries, names)
    }

    private fun decodeStored(text: String): StoredGlance? =
        try {
            WireJson.decodeFromString(StoredGlance.serializer(), text)
        } catch (_: SerializationException) {
            null
        } catch (_: IllegalArgumentException) {
            null
        }

    companion object {
        private val LOCK = Any()
        private const val FILE = "sikemux-live-agents"
        private const val GLANCE = "glance:"
        private const val NAME = "name:"
        private const val STALE_MS = 20L * 60_000L
        private const val MAX_STORED_AGENTS = 6

        fun formatShortText(
            needed: Int,
            working: Int,
        ): String = formatShortChip(needed, working)

        internal fun extractLiveDetails(view: DeviceView): List<LiveAgentDetail> {
            val active = collectActiveRows(view)
            val byId = active.associateBy { it.agentId }
            val projectNames = view.workspace.projects.associate { it.path to it.name }
            val callsByAgent =
                view.calls
                    .orEmpty()
                    .filter { it.waiting }
                    .sortedByDescending { it.raisedAt }
                    .associateBy { it.asker.agentId }
            val needsByAgent =
                view.inbox.items
                    .filter { it.tier == InboxTier.NEEDS && it.agentId != null }
                    .associateBy { it.agentId.orEmpty() }

            val needing =
                view.inbox.glance
                    ?.rows
                    .orEmpty()
                    .map { row ->
                        val shown = byId[row.agentId]
                        val call = callsByAgent[row.agentId]
                        val needItem = needsByAgent[row.agentId]
                        val askSummary =
                            call?.headline?.cleanInline()
                                ?: call?.title?.cleanInline()
                                ?: call?.question?.cleanInline()
                                ?: needItem?.what?.cleanInline()
                                ?: needItem?.heading?.cleanInline()
                        val project =
                            shown?.projectName?.cleanInline()
                                ?: call?.project?.let { projectNames[it]?.cleanInline() }
                                ?: needItem?.projectName?.cleanInline()
                        LiveAgentDetail(
                            agentId = row.agentId,
                            name = row.name?.cleanInline() ?: shown?.displayName() ?: call?.asker?.name?.cleanInline(),
                            title = row.title.cleanInline().orEmpty(),
                            project = project,
                            needsYou = true,
                            askSummary = askSummary,
                            callId = call?.id,
                        )
                    }

            val working =
                active
                    .filter { it.group == AgentGroup.WORKING }
                    .sortedByDescending { it.activeAt ?: it.startedAt ?: 0L }
                    .take(MAX_STORED_AGENTS)
                    .map { agent ->
                        LiveAgentDetail(
                            agentId = agent.agentId,
                            name = agent.displayName(),
                            title = if (agent.titled) agent.title.cleanInline().orEmpty() else "",
                            project = agent.projectName?.cleanInline(),
                            needsYou = false,
                        )
                    }

            return (needing + working).take(MAX_STORED_AGENTS)
        }

        private fun collectActiveRows(view: DeviceView): List<ActiveRow> =
            buildList {
                view.inbox.agents
                    .filter { it.settledAt == null }
                    .mapTo(this) { it.toActiveRow() }
                view.inbox.remoteAgents
                    .filter { it.reachable }
                    .mapTo(this) { it.toActiveRow() }
            }

        private fun AgentShown.toActiveRow(): ActiveRow =
            ActiveRow(
                agentId = agentId,
                name = name,
                chief = chief == true,
                title = title,
                titled = titled == true,
                group = group,
                projectName = projectName,
                activeAt = activeAt,
                startedAt = startedAt,
            )

        private fun RemoteAgent.toActiveRow(): ActiveRow =
            ActiveRow(
                agentId = agentId,
                name = name,
                chief = chief == true,
                title = title,
                titled = titled == true,
                group = group,
                projectName = projectName,
                activeAt = activeAt,
                startedAt = startedAt,
            )
    }
}
