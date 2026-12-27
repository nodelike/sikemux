package com.nodelike.sikemux.core

import androidx.compose.runtime.Immutable
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import java.io.File

@Immutable
@Serializable
data class JoinFailure(
    val title: String,
    val detail: String,
    val held: Boolean = false,
)

@Immutable
sealed interface HostJoinState {
    data class Joining(val dialingSinceMs: Long? = null) : HostJoinState

    data class Stopped(val failure: JoinFailure) : HostJoinState
}

@Immutable
data class AccountHostDescriptor(
    val key: String,
    val name: String,
    val serverId: ServerId = ServerId.CLOUD,
)

@Serializable
private data class HeldHostsRecord(
    val account: String,
    val hosts: Map<String, JoinFailure> = emptyMap(),
)

internal class HeldHostsStore(
    private val cloudFile: File,
    private val scope: CoroutineScope,
    private val ioDispatcher: CoroutineDispatcher,
) {
    private val jobsLock = Any()
    private val fileJobs = LinkedHashMap<ServerId, Job>()

    suspend fun read(
        serverId: ServerId,
        account: String,
    ): Map<String, JoinFailure> {
        val pending = synchronized(jobsLock) { fileJobs[serverId] }
        pending?.join()
        val target = fileFor(serverId)
        return withContext(ioDispatcher) {
            if (!target.exists()) return@withContext emptyMap()
            try {
                val parsed = WireJson.decodeFromString<HeldHostsRecord>(target.readText(Charsets.UTF_8))
                val matchesAccount =
                    parsed.account == account ||
                        (serverId.isCloud && parsed.account == "${serverId.value}:$account")
                if (matchesAccount) parsed.hosts else emptyMap()
            } catch (_: Exception) {
                emptyMap()
            }
        }
    }

    /** Registers a lazy write job in per-server FIFO order; caller must call [Job.start] after releasing locks. */
    fun enqueueWrite(
        serverId: ServerId,
        account: String,
        held: Map<String, JoinFailure>,
    ): Job {
        val target = fileFor(serverId)
        return enqueue(serverId) {
            if (held.isEmpty()) {
                target.delete()
            } else {
                val bytes =
                    WireJson.encodeToString(HeldHostsRecord(account = account, hosts = held))
                        .toByteArray(Charsets.UTF_8)
                writeAtomicBytes(target, bytes)
            }
        }
    }

    /** Registers a lazy delete job in per-server FIFO order; caller must call [Job.start] after releasing locks. */
    fun enqueueDelete(serverId: ServerId): Job {
        val target = fileFor(serverId)
        return enqueue(serverId) {
            target.delete()
        }
    }

    private fun fileFor(serverId: ServerId): File =
        if (serverId.isCloud) {
            cloudFile
        } else {
            val baseName = cloudFile.nameWithoutExtension
            val ext = cloudFile.extension.takeIf { it.isNotEmpty() }?.let { ".$it" }.orEmpty()
            File(cloudFile.parentFile, "$baseName-${serverId.value}$ext")
        }

    private fun enqueue(
        serverId: ServerId,
        work: () -> Unit,
    ): Job =
        synchronized(jobsLock) {
            val previous = fileJobs[serverId]
            val next =
                scope.launch(ioDispatcher, start = CoroutineStart.LAZY) {
                    previous?.join()
                    runCatching(work)
                }
            fileJobs[serverId] = next
            next
        }
}
