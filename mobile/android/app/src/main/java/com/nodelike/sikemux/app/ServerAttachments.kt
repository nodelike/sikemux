package com.nodelike.sikemux.app

import android.content.Context
import com.nodelike.sikemux.auth.AccountState
import com.nodelike.sikemux.auth.JoinTicket
import com.nodelike.sikemux.auth.Registration
import com.nodelike.sikemux.auth.ServerPlane
import com.nodelike.sikemux.auth.ServerRegistry
import com.nodelike.sikemux.auth.ServerSummary
import com.nodelike.sikemux.auth.accountJson
import com.nodelike.sikemux.auth.hosts
import com.nodelike.sikemux.auth.keptProfile
import com.nodelike.sikemux.auth.listed
import com.nodelike.sikemux.core.AccountHostDescriptor
import com.nodelike.sikemux.core.ServerId
import com.nodelike.sikemux.home.AccountHostInfo
import com.nodelike.sikemux.home.AccountHostsState
import com.nodelike.sikemux.notify.NotifyPrefsStore
import com.nodelike.sikemux.notify.PushTokens
import com.nodelike.sikemux.stash.StashApi
import kotlinx.coroutines.CoroutineScope
import okhttp3.OkHttpClient
import java.util.concurrent.ConcurrentHashMap

internal class ServerAttachments(
    private val context: Context,
    private val httpClient: OkHttpClient,
    private val notifyPrefs: NotifyPrefsStore,
    private val scope: CoroutineScope,
) {
    private val stashApis = ConcurrentHashMap<ServerId, StashApi>()
    private val pushTokenMap = ConcurrentHashMap<ServerId, PushTokens>()

    fun attach(plane: ServerPlane) {
        stashApis.computeIfAbsent(plane.serverId) {
            StashApi(
                api = plane.accountStore.api,
                apiUrl = plane.accountStore.config.apiUrl,
                http = httpClient,
                token = plane.accountStore.tokenProvider,
            )
        }
        pushTokenMap.computeIfAbsent(plane.serverId) {
            PushTokens(
                context = context,
                api = plane.accountStore.api,
                identityStore = plane.identityStore,
                prefs = notifyPrefs,
                scope = scope,
                serverId = plane.serverId,
                pushAllowed = { plane.pushEnabled },
            )
        }
    }

    fun detach(serverId: ServerId) {
        stashApis.remove(serverId)
        pushTokenMap.remove(serverId)?.forget()
    }

    fun stashApiFor(serverId: ServerId): StashApi = stashApis[serverId] ?: stashApis.getValue(ServerId.CLOUD)

    fun pushTokensFor(serverId: ServerId): PushTokens? = pushTokenMap[serverId]

    fun requirePushTokens(serverId: ServerId): PushTokens = pushTokenMap.getValue(serverId)

    fun syncAllPushTokens() {
        pushTokenMap.values.forEach { it.syncSoon() }
    }
}

internal fun buildAccountHostsState(servers: List<ServerSummary>): AccountHostsState {
    val listed = servers.listed()
    val profile = listed.firstNotNullOfOrNull { it.accountState.keptProfile }
    return AccountHostsState(
        hosts =
            listed.flatMap { it.hosts.hosts }.distinctBy { it.key }.map { host ->
                AccountHostInfo(
                    key = host.key,
                    name = host.name?.takeIf(String::isNotBlank) ?: host.key.take(8),
                    platform = host.platform,
                )
            },
        loaded = listed.any { it.hosts.loaded },
        problem = listed.firstNotNullOfOrNull { it.hosts.problem },
        accountLabel = profile?.name,
        accountImageUrl = profile?.imageUrl,
        servers = servers,
    )
}

internal suspend fun fetchServerJoinTicket(
    registry: ServerRegistry,
    serverId: ServerId,
    hostCore: String,
): String {
    val plane = registry.plane(serverId) ?: registry.cloudPlane
    val phoneId = plane.identityStore.deviceIdentity().id()
    val ticket = plane.accountStore.api.join(phone = phoneId, host = hostCore)
    return accountJson.encodeToString(JoinTicket.serializer(), ticket)
}

internal fun registeredHostDescriptors(registry: ServerRegistry): List<AccountHostDescriptor> =
    registry.planes.flatMap { plane ->
        val signedIn = plane.accountStore.state.value as? AccountState.SignedIn ?: return@flatMap emptyList()
        if (signedIn.registration != Registration.Registered || !signedIn.hosts.loaded) return@flatMap emptyList()
        signedIn.hosts.hosts.map { host ->
            AccountHostDescriptor(
                key = host.key,
                name = host.name ?: host.key.take(8),
                serverId = plane.serverId,
            )
        }
    }
