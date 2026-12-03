package com.nodelike.sikemux.core

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.TimeoutCancellationException
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.SerializationException
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject
import uniffi.sikemux_mobile.ConnectionInterface
import uniffi.sikemux_mobile.MobileException
import java.io.File

object HostCalls {
    const val DEFAULT_TIMEOUT_MS = 30_000L
    const val FILE_TIMEOUT_MS = 120_000L

    suspend fun <Params, Answer> invoke(
        connection: ConnectionInterface,
        spec: PhoneCallable<Params, Answer>,
        params: Params,
        timeoutMs: Long = DEFAULT_TIMEOUT_MS,
        dispatcher: CoroutineDispatcher = Dispatchers.Default,
    ): Answer =
        withContext(dispatcher) {
            val encodedParams =
                try {
                    WireJson.encodeToString(spec.paramsSerializer, params)
                } catch (error: SerializationException) {
                    throw HostCallError.InvalidPayload(
                        method = spec.method,
                        detail = "Could not encode ${spec.method} parameters.",
                        cause = error,
                    )
                }
            val rawAnswer =
                runTimedCall(spec.method, timeoutMs) {
                    connection.call(method = spec.method, paramsJson = encodedParams)
                }
            try {
                WireJson.decodeFromString(spec.answerSerializer, rawAnswer)
            } catch (error: SerializationException) {
                throw HostCallError.InvalidPayload(
                    method = spec.method,
                    detail = "The host answered ${spec.method} with unreadable data.",
                    cause = error,
                )
            }
        }

    suspend fun <Answer> invoke(
        connection: ConnectionInterface,
        spec: PhoneCallable<NoParams, Answer>,
        timeoutMs: Long = DEFAULT_TIMEOUT_MS,
        dispatcher: CoroutineDispatcher = Dispatchers.Default,
    ): Answer = invoke(connection, spec, NoParams(), timeoutMs, dispatcher)

    suspend fun <Params> invokeToFile(
        connection: ConnectionInterface,
        spec: PhoneCallable<Params, *>,
        params: Params,
        field: String,
        destination: File,
        timeoutMs: Long = FILE_TIMEOUT_MS,
        dispatcher: CoroutineDispatcher = Dispatchers.IO,
    ): JsonObject =
        withContext(dispatcher) {
            val encodedParams =
                try {
                    WireJson.encodeToString(spec.paramsSerializer, params)
                } catch (error: SerializationException) {
                    throw HostCallError.InvalidPayload(
                        method = spec.method,
                        detail = "Could not encode ${spec.method} parameters.",
                        cause = error,
                    )
                }
            destination.parentFile?.mkdirs()
            val rawRest =
                runTimedCall(spec.method, timeoutMs) {
                    connection.callToFile(
                        method = spec.method,
                        paramsJson = encodedParams,
                        field = field,
                        path = destination.absolutePath,
                    )
                }
            try {
                WireJson.parseToJsonElement(rawRest).jsonObject
            } catch (error: RuntimeException) {
                throw HostCallError.InvalidPayload(
                    method = spec.method,
                    detail = "The host answered ${spec.method} with unreadable metadata.",
                    cause = error,
                )
            }
        }

    private suspend fun <T> runTimedCall(
        method: String,
        timeoutMs: Long,
        block: suspend () -> T,
    ): T =
        try {
            withTimeout(timeoutMs) { block() }
        } catch (_: TimeoutCancellationException) {
            throw HostCallError.TimedOut(method = method, timeoutMs = timeoutMs)
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (mobile: MobileException) {
            throw mapMobileException(method, mobile)
        } catch (error: Exception) {
            throw HostCallError.Transport(detail = problemOf(error), cause = error)
        }

    private fun mapMobileException(
        method: String,
        error: MobileException,
    ): HostCallError =
        when (error) {
            is MobileException.Refused ->
                HostCallError.Refused(
                    method = method,
                    detail = error.detail,
                    kind = error.refusalKind(),
                    cause = error,
                )
            is MobileException.Unpaired -> HostCallError.Unpaired(cause = error)
            is MobileException.Outdated ->
                HostCallError.Outdated(
                    side = if (error.macIsOlder) OutdatedSide.Host else OutdatedSide.Phone,
                    cause = error,
                )
            is MobileException.Invalid ->
                HostCallError.InvalidPayload(method = method, detail = error.detail, cause = error)
            is MobileException.Connection ->
                HostCallError.Transport(detail = error.detail, cause = error)
        }
}

suspend fun <Params, Answer> ConnectionInterface.call(
    spec: PhoneCallable<Params, Answer>,
    params: Params,
    timeoutMs: Long = HostCalls.DEFAULT_TIMEOUT_MS,
): Answer = HostCalls.invoke(this, spec, params, timeoutMs)

suspend fun <Answer> ConnectionInterface.call(
    spec: PhoneCallable<NoParams, Answer>,
    timeoutMs: Long = HostCalls.DEFAULT_TIMEOUT_MS,
): Answer = HostCalls.invoke(this, spec, timeoutMs)

suspend fun <Params> ConnectionInterface.callToFile(
    spec: PhoneCallable<Params, *>,
    params: Params,
    field: String,
    destination: File,
    timeoutMs: Long = HostCalls.FILE_TIMEOUT_MS,
): JsonObject = HostCalls.invokeToFile(this, spec, params, field, destination, timeoutMs)
