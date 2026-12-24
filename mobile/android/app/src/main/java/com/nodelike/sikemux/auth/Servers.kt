package com.nodelike.sikemux.auth

import android.app.Activity
import com.nodelike.sikemux.core.DiscoveredServer
import com.nodelike.sikemux.core.ServerId
import kotlinx.coroutines.flow.StateFlow

/** The servers this phone knows, and what a person can do with them. */
interface Servers {
    val all: StateFlow<List<ServerSummary>>

    suspend fun find(urlOrEmail: String): DiscoveredServer

    /** Signs in to a found server. One the phone did not know leaves again when that does not work out. */
    suspend fun signIn(
        found: DiscoveredServer,
        activity: Activity,
    )

    suspend fun signInAgain(
        id: ServerId,
        activity: Activity,
    )

    /** Tries the server again now, and answers how it is doing once that has worked or failed. */
    suspend fun retry(id: ServerId): ServerReach

    /** Null once signed out, else why the server could not be told. */
    suspend fun signOut(id: ServerId): String?

    suspend fun signOutAnyway(id: ServerId)

    suspend fun remove(id: ServerId)

    suspend fun deviceKey(id: ServerId): String
}

/** The servers to list: Sikemux Cloud first, unless signed out of it, then the rest by name. */
fun List<ServerSummary>.listed(): List<ServerSummary> =
    filter { !it.isCloud || it.reach != ServerReach.SignedOut }
        .sortedWith(compareBy<ServerSummary> { !it.isCloud }.thenBy(String.CASE_INSENSITIVE_ORDER) { it.displayName })

fun List<ServerSummary>.anySignedIn(): Boolean = any { it.accountState.keptProfile != null }

/** The names of the servers this phone is signed in to, besides one. */
fun List<ServerSummary>.othersSignedIn(besides: ServerId?): List<String> =
    listed().filter { it.id != besides && it.accountState.keptProfile != null }.map { it.displayName }

/** "Sikemux Cloud stays signed in" for every server but one, or null when there is no other. */
fun List<ServerSummary>.othersStay(besides: ServerId?): String? {
    val others = othersSignedIn(besides)
    return when (others.size) {
        0 -> null
        1 -> "${others.single()} stays signed in"
        else -> "${others.joinedNames()} stay signed in"
    }
}

fun List<String>.joinedNames(): String = if (size < 2) joinToString() else "${dropLast(1).joinToString()} and ${last()}"
