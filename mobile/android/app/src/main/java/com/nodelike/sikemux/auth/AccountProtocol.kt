package com.nodelike.sikemux.auth

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.core.AppConfig
import com.nodelike.sikemux.core.RevokeReason
import kotlinx.serialization.Serializable

@Serializable(with = DeviceRoleSerializer::class)
enum class DeviceRole(
    override val wire: String,
) : WireValue {
    Host("host"),
    Client("client"),
    Unknown("unknown"),
}

object DeviceRoleSerializer : WireEnumSerializer<DeviceRole>("DeviceRole", DeviceRole.entries, DeviceRole.Unknown)

@Serializable(with = DevicePlatformSerializer::class)
enum class DevicePlatform(
    override val wire: String,
) : WireValue {
    Macos("macos"),
    Linux("linux"),
    Windows("windows"),
    Ios("ios"),
    Android("android"),
    Web("web"),
    Unknown("unknown"),
}

object DevicePlatformSerializer :
    WireEnumSerializer<DevicePlatform>("DevicePlatform", DevicePlatform.entries, DevicePlatform.Unknown)

@Serializable(with = AccountLifeSerializer::class)
enum class AccountLife(
    override val wire: String,
) : WireValue {
    Active("active"),
    Deleting("deleting"),
    Unknown("unknown"),
}

object AccountLifeSerializer : WireEnumSerializer<AccountLife>("AccountLife", AccountLife.entries, AccountLife.Unknown)

@Serializable(with = FoldWhySerializer::class)
enum class FoldWhy(
    override val wire: String,
) : WireValue {
    Invite("invite"),
    Share("share"),
    Browser("browser"),
    Domain("domain"),
    Address("address"),
    Seat("seat"),
    Unknown("unknown"),
}

object FoldWhySerializer : WireEnumSerializer<FoldWhy>("FoldWhy", FoldWhy.entries, FoldWhy.Unknown)

@Serializable(with = AccountEventTypeSerializer::class)
enum class AccountEventType(
    override val wire: String,
) : WireValue {
    DeviceAdded("device.added"),
    DeviceChanged("device.changed"),
    DeviceRevoked("device.revoked"),
    AccountDeleted("account.deleted"),
    StashAdded("stash.added"),
    StashChanged("stash.changed"),
    StashRemoved("stash.removed"),
    StashSeen("stash.seen"),
    Unknown("unknown"),
    ;

    val isStash: Boolean get() = this in setOf(StashAdded, StashChanged, StashRemoved, StashSeen)
}

object AccountEventTypeSerializer :
    WireEnumSerializer<AccountEventType>("AccountEventType", AccountEventType.entries, AccountEventType.Unknown)

@Immutable
@Serializable
data class WireAccount(
    val status: AccountLife,
    val deletesAt: String? = null,
    val restorableDays: Int = AppConfig.restorableDays,
)

@Immutable
@Serializable
data class WireDevice(
    val key: String,
    val role: DeviceRole,
    val name: String,
    val platform: DevicePlatform,
    val channel: String? = null,
    val createdAt: String,
    val lastSeenAt: String? = null,
)

@Serializable
data class DeviceList(
    val devices: List<WireDevice>,
)

@Serializable
data class Challenge(
    val nonce: String,
)

@Serializable
data class DeviceRegistration(
    val key: String,
    val role: DeviceRole,
    val name: String,
    val platform: DevicePlatform,
    val nonce: String,
    val signature: String,
)

@Serializable
data class JoinRequest(
    val host: String,
)

@Immutable
@Serializable
data class JoinTicket(
    val v: Int,
    val keyId: String,
    val account: String,
    val host: String,
    val phone: String,
    val issuedAt: Long,
    val expiresAt: Long,
    val via: String? = null,
    val viaName: String? = null,
    val handsOnly: Boolean? = null,
    val lookOnly: Boolean? = null,
    val signature: String,
)

@Immutable
@Serializable
data class AccountEvent(
    val id: Long,
    val type: AccountEventType,
    val at: String,
    val key: String? = null,
    val role: DeviceRole? = null,
    val reason: RevokeReason? = null,
)

@Immutable
@Serializable
data class FoldCatch(
    val ask: Boolean,
    val why: FoldWhy? = null,
    val mustFold: Boolean = false,
    val address: String? = null,
    val deletesAt: String? = null,
    val title: String? = null,
    val words: String? = null,
)

@Serializable
data class FoldCatchRequest(
    val hint: String? = null,
)

@Immutable
@Serializable
data class FoldIntent(
    val id: String,
    val secret: String,
    val expiresAt: String,
    val waitingWords: String,
)

@Immutable
@Serializable
data class FoldPreview(
    val why: FoldWhy,
    val address: String,
    val title: String,
    val words: String,
    val doneTitle: String,
    val doneWords: String,
)

@Serializable
data class FoldSecret(
    val secret: String,
)

@Serializable
data class FoldStart(
    val why: FoldWhy,
)

@Immutable
@Serializable
data class PendingHost(
    val key: String,
    val name: String,
    val platform: DevicePlatform,
    val channel: String,
    val expiresAt: String,
    val requestedAt: String,
    val requestedFrom: String? = null,
    val requestedNear: String? = null,
    val removedAt: String? = null,
)

@Serializable
data class AccountDeletionRequest(
    val appleAuthorizationCode: String? = null,
)

@Serializable
data class ApiErrorBody(
    val error: ApiErrorDetail,
)

@Serializable
data class ApiErrorDetail(
    val code: String,
    val message: String,
    val reverifyWithinMinutes: Int? = null,
)
