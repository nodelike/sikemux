package com.nodelike.sikemux.notify

import android.content.Context
import androidx.compose.runtime.Immutable
import androidx.core.content.edit
import com.nodelike.sikemux.core.ActivityGlance
import com.nodelike.sikemux.core.ActivityProject
import com.nodelike.sikemux.core.ActivityRow
import com.nodelike.sikemux.core.PairedDevice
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
    val needed: Int,
    val working: Int,
    val done: Int,
    val updatedAt: Long,
)

@Serializable
private data class StoredGlance(
    val glance: ActivityGlance,
    val at: Long,
)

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
    ): LiveAgentsState? =
        synchronized(LOCK) {
            prefs.edit {
                if (glance.isActive) {
                    val encoded = WireJson.encodeToString(StoredGlance.serializer(), StoredGlance(glance, now))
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
        return aggregate(entries, names)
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
        private const val DOUBLE_DIGIT = 10
        private const val SHORT_CAP = 99
        private const val MAX_PROJECTS = 2

        private fun aggregate(
            entries: List<Pair<String, StoredGlance>>,
            names: Map<String, String>,
        ): LiveAgentsState? {
            if (entries.isEmpty()) return null
            val ordered =
                entries.sortedWith(
                    compareByDescending<Pair<String, StoredGlance>> { it.second.glance.needed }
                        .thenByDescending { it.second.at },
                )
            val needed = ordered.sumOf { it.second.glance.needed }.coerceAtMost(Int.MAX_VALUE.toLong()).toInt()
            val working = ordered.sumOf { it.second.glance.working }.coerceAtMost(Int.MAX_VALUE.toLong()).toInt()
            val done = ordered.sumOf { it.second.glance.done }.coerceAtMost(Int.MAX_VALUE.toLong()).toInt()
            if (needed == 0 && working == 0) return null
            val updatedAt = ordered.maxOf { it.second.at }
            val primaryRow =
                ordered.firstNotNullOfOrNull { (host, stored) ->
                    stored.glance.rows.firstOrNull()?.let { host to it }
                }
            val projects = collectProjects(ordered)
            val subText =
                if (ordered.size == 1) {
                    names[ordered.first().first]
                } else {
                    "${ordered.size} hosts"
                }
            val url =
                when {
                    primaryRow != null -> "sikemux://device/${primaryRow.first}/chat/${primaryRow.second.agentId}"
                    ordered.size == 1 -> "sikemux://device/${ordered.first().first}"
                    else -> null
                }
            return LiveAgentsState(
                title = formatTitle(needed, working),
                text = formatDetail(primaryRow?.second, needed, working, projects, done),
                subText = subText,
                shortText = formatShortText(needed, working),
                url = url,
                needed = needed,
                working = working,
                done = done,
                updatedAt = updatedAt,
            )
        }

        private fun collectProjects(entries: List<Pair<String, StoredGlance>>): List<ActivityProject> {
            val totals = linkedMapOf<String, Long>()
            for ((_, stored) in entries) {
                for (project in stored.glance.projects) {
                    val label = project.name.trim()
                    totals[label] = (totals[label] ?: 0L) + project.working
                }
            }
            return totals.entries
                .sortedByDescending { it.value }
                .take(MAX_PROJECTS)
                .map { (name, count) -> ActivityProject(name = name, working = count) }
        }

        fun formatShortText(
            needed: Int,
            working: Int,
        ): String =
            if (needed > 0) {
                when {
                    needed > SHORT_CAP -> "$SHORT_CAP+"
                    needed < DOUBLE_DIGIT -> "$needed need"
                    else -> "$needed ask"
                }
            } else {
                when {
                    working > SHORT_CAP -> "$SHORT_CAP+"
                    working < DOUBLE_DIGIT -> "$working live"
                    else -> "$working run"
                }
            }

        private fun formatTitle(
            needed: Int,
            working: Int,
        ): String {
            val needWord = if (needed == 1) "needs" else "need"
            val agentWord = if (working == 1) "agent" else "agents"
            return when {
                needed > 0 && working > 0 -> "$needed $needWord you · $working working"
                needed > 0 -> "$needed $needWord you"
                else -> "$working $agentWord working"
            }
        }

        private fun formatDetail(
            primary: ActivityRow?,
            needed: Int,
            working: Int,
            projects: List<ActivityProject>,
            done: Int,
        ): String {
            if (primary != null) {
                val lead =
                    primary.name
                        ?.takeIf { it.isNotBlank() }
                        ?.let { "@$it: ${primary.title}" }
                        ?: primary.title
                val extra = needed - 1
                return if (extra > 0) "$lead (+$extra more)" else lead
            }
            if (projects.isNotEmpty()) {
                return projects.joinToString(", ") { project ->
                    if (project.name.isNotBlank()) {
                        "${project.name} (${project.working})"
                    } else {
                        "${project.working} working"
                    }
                }
            }
            if (done > 0) return "$done finished"
            return if (working == 1) "1 agent running" else "$working agents running"
        }
    }
}
