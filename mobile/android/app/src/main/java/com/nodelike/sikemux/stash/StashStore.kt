package com.nodelike.sikemux.stash

import androidx.compose.runtime.Immutable
import androidx.compose.runtime.Stable
import com.nodelike.sikemux.auth.AccountProblem
import com.nodelike.sikemux.auth.accountJson
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException
import java.io.File
import java.io.IOException
import java.time.Instant
import java.time.format.DateTimeParseException

/** The calls the stash makes to the account server. */
interface StashServer {
    suspend fun list(cursor: String?): StashList

    suspend fun take(id: String)

    suspend fun remove(id: String)

    suspend fun see(at: String): String
}

enum class StashPhase { LOADING, READY, OFFLINE }

/** What the phone knows of the stash; `seenAt` is when the person last looked at it on any device. */
@Immutable
data class Stash(
    val items: List<StashItem> = emptyList(),
    val seenAt: String? = null,
    val phase: StashPhase = StashPhase.LOADING,
    val problem: String? = null,
) {
    /** The items stashed since the person last looked at the stash, newest first. */
    val fresh: List<StashItem>
        get() {
            val seen = seenAt?.let(::instantOf) ?: return items
            return items.filter { item -> instantOf(item.createdAt)?.isAfter(seen) ?: true }
        }
}

@Serializable
private data class Kept(
    val items: List<StashItem>,
    val seenAt: String? = null,
)

/**
 * The account's untaken stash, kept in `file` so the last read shows at once and while offline. Files brought down
 * for items no longer in the stash are cleared from `downloads` after each read.
 */
@Stable
class StashStore(
    private val server: StashServer,
    private val file: File,
    val downloads: File,
    private val scope: CoroutineScope,
) {
    private val state = MutableStateFlow(load())
    private var reading = 0
    private var settling: Job? = null

    val stash: StateFlow<Stash> = state.asStateFlow()

    fun follow(changes: Flow<Unit>) {
        scope.launch { changes.collect { changed() } }
    }

    /** Reads the untaken stash again; what was shown stays while it does. */
    suspend fun refresh() {
        val read = ++reading
        if (state.value.phase == StashPhase.OFFLINE && state.value.items.isEmpty()) state.value = Stash()
        try {
            val items = mutableListOf<StashItem>()
            var seenAt: String? = null
            var cursor: String? = null
            do {
                val page = server.list(cursor)
                items += page.items
                seenAt = page.seenAt
                cursor = page.cursor
            } while (cursor != null)
            if (read != reading) return
            state.value = Stash(items, seenAt, StashPhase.READY)
            keep()
            cleanDownloads(items)
        } catch (problem: AccountProblem) {
            if (read == reading) state.update { it.copy(phase = StashPhase.OFFLINE, problem = problem.message) }
        }
    }

    /** The account's stash changed somewhere: read it again once the burst of changes settles. */
    fun changed() {
        settling?.cancel()
        settling =
            scope.launch {
                delay(SETTLE_MS)
                refresh()
            }
    }

    /** Takes items out at once here, and on the server as used; one the server refused comes back on the next read. */
    suspend fun take(ids: Collection<String>) {
        if (ids.isEmpty()) return
        state.update { now -> now.copy(items = now.items.filter { it.id !in ids }) }
        keep()
        ids.forEach { id ->
            try {
                server.take(id)
            } catch (_: AccountProblem) {
            }
        }
    }

    suspend fun remove(id: String) {
        val before = state.value.items
        state.update { now -> now.copy(items = now.items.filter { it.id != id }) }
        try {
            server.remove(id)
            keep()
        } catch (problem: AccountProblem) {
            state.update { it.copy(items = before) }
            throw problem
        }
    }

    /** The person has looked at the stash: what it holds now is no longer new, on any device. */
    suspend fun see() {
        val now = state.value
        val newest = now.items.firstOrNull()?.createdAt ?: return
        if (now.fresh.isEmpty()) return
        state.update { it.copy(seenAt = newest) }
        try {
            val at = server.see(newest)
            state.update { it.copy(seenAt = at) }
        } catch (_: AccountProblem) {
        }
        keep()
    }

    /** Forgets the stash on signing out: what was shown, what was kept and every file brought down. */
    fun forget() {
        settling?.cancel()
        reading++
        state.value = Stash()
        file.delete()
        downloads.deleteRecursively()
    }

    fun downloadFolder(id: String): File = File(downloads, id)

    private fun keep() {
        val now = state.value
        try {
            file.parentFile?.mkdirs()
            val temp = File(file.path + ".new")
            temp.writeText(accountJson.encodeToString(Kept.serializer(), Kept(now.items, now.seenAt)))
            if (!temp.renameTo(file)) temp.delete()
        } catch (_: IOException) {
        }
    }

    private fun load(): Stash {
        if (!file.exists()) return Stash()
        return try {
            val kept = accountJson.decodeFromString(Kept.serializer(), file.readText())
            Stash(kept.items, kept.seenAt, StashPhase.LOADING)
        } catch (_: IOException) {
            Stash()
        } catch (_: SerializationException) {
            Stash()
        } catch (_: IllegalArgumentException) {
            Stash()
        }
    }

    private fun cleanDownloads(items: List<StashItem>) {
        val kept = items.flatMap { item -> listOf(item.id) + item.attachments.orEmpty().map { it.id } }.toSet()
        downloads.listFiles()?.filter { it.name !in kept }?.forEach { it.deleteRecursively() }
    }

    companion object {
        /** Live events often come in a burst, such as a file and then its link preview; one read follows them. */
        const val SETTLE_MS = 300L
    }
}

internal fun instantOf(text: String): Instant? =
    try {
        Instant.parse(text)
    } catch (_: DateTimeParseException) {
        null
    }
