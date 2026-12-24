package com.nodelike.sikemux.auth

import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.Json
import okhttp3.Call
import okhttp3.Callback
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import java.io.IOException
import java.util.concurrent.TimeUnit
import kotlin.coroutines.resumeWithException

val accountJson =
    Json {
        ignoreUnknownKeys = true
        explicitNulls = false
        encodeDefaults = true
    }

fun accountHttpClient(): OkHttpClient =
    OkHttpClient
        .Builder()
        .callTimeout(HTTP_TIMEOUT_SECONDS, TimeUnit.SECONDS)
        .build()

private const val HTTP_TIMEOUT_SECONDS = 30L

// Reads and closes the response on IO so callers on the main dispatcher never touch sockets.
suspend fun <T> OkHttpClient.await(
    request: Request,
    dispatcher: CoroutineDispatcher = Dispatchers.IO,
    read: (Response) -> T,
): T =
    withContext(dispatcher) {
        val call = newCall(request)
        suspendCancellableCoroutine { continuation ->
            continuation.invokeOnCancellation {
                runOffCallingThread { call.cancel() }
            }
            call.enqueue(
                object : Callback {
                    override fun onResponse(
                        call: Call,
                        response: Response,
                    ) {
                        if (continuation.isActive) {
                            continuation.resume(response) { _, value, _ ->
                                runOffCallingThread { value.close() }
                            }
                        } else {
                            response.close()
                        }
                    }

                    override fun onFailure(
                        call: Call,
                        e: IOException,
                    ) {
                        if (continuation.isActive) continuation.resumeWithException(e)
                    }
                },
            )
        }.use(read)
    }

internal fun OkHttpClient.runOffCallingThread(work: () -> Unit) {
    runCatching { dispatcher.executorService.execute(work) }.onFailure { work() }
}
