package com.nodelike.sikemux.settings

import androidx.compose.runtime.Immutable
import androidx.compose.runtime.Stable
import com.nodelike.sikemux.auth.AccountProblem
import com.nodelike.sikemux.auth.AccountStore
import com.nodelike.sikemux.core.CoreId
import com.nodelike.sikemux.core.DeviceIdentityStore
import com.nodelike.sikemux.notify.PushTokens
import kotlinx.serialization.Serializable

/** This phone as the account sees it. */
@Immutable
data class ThisPhone(
    val name: String,
    val deviceId: String,
    val shortKey: String,
)

@Serializable
private data class StaffOnly(
    val staff: Boolean = false,
)

/** What the account sheet does beyond drawing: reads this phone and the staff badge, and signs out. */
@Stable
class AccountActions(
    private val account: AccountStore,
    private val identity: DeviceIdentityStore,
    private val pushTokens: PushTokens,
    private val serverName: String = "Sikemux",
) {
    suspend fun phone(deviceKey: String) = ThisPhone(identity.deviceName(), deviceKey, CoreId(deviceKey).short)

    suspend fun staff(): Boolean =
        try {
            account.api.send("GET", "/v1/account", StaffOnly.serializer()).staff
        } catch (ignored: AccountProblem) {
            false
        }

    fun retryRegistration() = account.retryRegistration()

    /**
     * Stops notifications and takes this phone off the account before forgetting the account here. Answers why
     * the server could not be told, leaving the person signed in to choose, or null once they are signed out.
     */
    suspend fun signOut(): String? {
        try {
            pushTokens.stop()
            account.api.removeDevice(identity.deviceIdentity().id())
        } catch (problem: AccountProblem) {
            return if (problem.unreachable) "Can't reach $serverName" else problem.message
        }
        pushTokens.forget()
        account.signOutHere(confirmed = true)
        return null
    }

    /** Signs out without the server's word; the phone gets a new key so the account's copy of it is no use. */
    suspend fun signOutAnyway() {
        pushTokens.forget()
        account.signOutHere(confirmed = false)
    }
}
