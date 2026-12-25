package com.nodelike.sikemux.core

import androidx.compose.runtime.Immutable
import uniffi.sikemux_mobile.MobileException

@Immutable
@JvmInline
value class CoreId(val value: String) {
    val short: String get() = value.take(8)
}

@Immutable
@JvmInline
value class AgentId(val value: String)

@Immutable
@JvmInline
value class CallId(val value: String)

@Immutable
@JvmInline
value class PageId(val value: String)

@Immutable
enum class OutdatedSide {
    Host,
    Phone,
}

sealed class HostCallError(
    override val message: String,
    override val cause: Throwable? = null,
) : Exception(message, cause) {
    class NotConnected(
        val core: String? = null,
    ) : HostCallError("The host is not connected.")

    class TimedOut(
        val method: String,
        val timeoutMs: Long,
    ) : HostCallError("The host did not answer $method in time.")

    class Refused(
        val method: String,
        val detail: String,
        val kind: ErrorKind?,
        cause: Throwable? = null,
    ) : HostCallError(detail, cause)

    class Unpaired(
        cause: Throwable? = null,
    ) : HostCallError("This host no longer knows this phone. Forget it, then connect again.", cause)

    class Outdated(
        val side: OutdatedSide,
        cause: Throwable? = null,
    ) : HostCallError(
            if (side == OutdatedSide.Host) {
                "Update Sikemux on this host to reach it from this app."
            } else {
                "Update this app to reach this host."
            },
            cause,
        )

    class Transport(
        val detail: String,
        cause: Throwable? = null,
    ) : HostCallError(detail, cause)

    class InvalidPayload(
        val method: String,
        val detail: String,
        cause: Throwable? = null,
    ) : HostCallError(detail, cause)
}

fun problemOf(error: Throwable): String =
    when (error) {
        is HostCallError.Transport -> cleanTransportProblem(error.detail)
        is HostCallError -> error.message
        is MobileException.Refused -> error.detail
        is MobileException.Connection -> cleanTransportProblem(error.detail)
        is MobileException.Invalid -> error.detail
        is MobileException.Unpaired -> "This host no longer knows this phone. Forget it, then connect again."
        is MobileException.Outdated ->
            if (error.macIsOlder) {
                "Update Sikemux on this host to reach it from this app."
            } else {
                "Update this app to reach this host."
            }
        else ->
            error.message?.takeIf { it.isNotBlank() }?.let(::cleanTransportProblem)
                ?: error::class.simpleName
                ?: "Something went wrong."
    }

private val RAW_TRANSPORT_MARKERS =
    listOf(
        "error sending request for url",
        "dns error",
        "failed to lookup address",
        "connection refused",
        "connection reset",
        "broken pipe",
        "tls error",
        "unexpected eof",
        "http2:",
        "error trying to connect",
    )

private fun cleanTransportProblem(message: String): String {
    val lower = message.lowercase()
    return if (RAW_TRANSPORT_MARKERS.any { it in lower }) "Can't reach this host." else message
}

fun MobileException.refusalKind(): ErrorKind? =
    when (this) {
        is MobileException.Refused -> kind?.let(ErrorKind::fromWire)
        else -> null
    }
