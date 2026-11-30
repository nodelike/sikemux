package com.nodelike.sikemux.auth

import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.serialization.Serializable
import java.security.MessageDigest

@Serializable
data class ReviewAccount(
    val addressSha256: String? = null,
)

@Serializable
data class ReviewSignInRequest(
    val email: String,
    val password: String,
)

@Serializable
data class ReviewSignIn(
    val ticket: String,
)

// The store reviewers' account signs in without an emailed code. The server publishes only its address's hash,
// so no other account's password is ever sent to the accounts server.
class DemoAccount(
    private val api: AccountApi,
) {
    private val lock = Mutex()
    private var asked = false
    private var addressSha256: String? = null

    suspend fun owns(email: String): Boolean {
        val demo = lock.withLock { if (asked || ask()) addressSha256 else null } ?: return false
        return sha256(email.lowercase()) == demo
    }

    suspend fun ticket(
        email: String,
        password: String,
    ): String =
        api
            .send(
                "POST",
                PATH,
                ReviewSignIn.serializer(),
                AccountApi.encode(ReviewSignInRequest.serializer(), ReviewSignInRequest(email, password)),
                signedIn = false,
            ).ticket

    private suspend fun ask(): Boolean {
        try {
            addressSha256 = api.send("GET", PATH, ReviewAccount.serializer(), signedIn = false).addressSha256
        } catch (problem: AccountProblem) {
            if (problem.status != AccountProblem.NOT_FOUND) return false
        }
        asked = true
        return true
    }

    private fun sha256(text: String): String =
        MessageDigest
            .getInstance("SHA-256")
            .digest(text.toByteArray())
            .joinToString("") { "%02x".format(it) }

    private companion object {
        const val PATH = "/v1/review-sign-in"
    }
}
