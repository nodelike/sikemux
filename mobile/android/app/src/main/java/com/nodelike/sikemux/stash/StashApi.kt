package com.nodelike.sikemux.stash

import com.nodelike.sikemux.auth.AccountApi
import com.nodelike.sikemux.auth.AccountProblem
import com.nodelike.sikemux.auth.await
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import okhttp3.MediaType.Companion.toMediaTypeOrNull
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.asRequestBody
import java.io.File
import java.io.IOException
import java.net.URLEncoder

/** The account server's stash: what the share screen adds to it. */
class StashApi(
    private val api: AccountApi,
    private val apiUrl: String,
    private val http: OkHttpClient,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    private val token: suspend () -> String?,
) {
    suspend fun add(add: StashAdd): StashItem =
        api.send("POST", "/v1/stash", StashItem.serializer(), AccountApi.encode(StashAdd.serializer(), add))

    /** Stashes a file as its bytes, with the note and target the person gave it. */
    suspend fun upload(
        file: File,
        name: String,
        mime: String,
        note: String? = null,
        target: StashTarget? = null,
    ): StashItem {
        val headers =
            buildMap {
                put("x-stash-name", encoded(name))
                note?.let { put("x-stash-note", encoded(it)) }
                target?.let {
                    put(
                        "x-stash-target",
                        encoded(AccountApi.encode(StashTarget.serializer(), it).toString()),
                    )
                }
            }
        val builder = authorized("/v1/stash")
        return withContext(ioDispatcher) {
            val request =
                builder
                    .post(file.asRequestBody(mime.toMediaTypeOrNull()))
                    .apply { headers.forEach { (key, value) -> header(key, value) } }
                    .build()
            val (status, text) = exchange(request) { it.code to it.body?.string().orEmpty() }
            AccountApi.readAnswer(status, text, StashItem.serializer())
        }
    }

    private suspend fun authorized(path: String): Request.Builder {
        val bearer = token() ?: throw AccountProblem.signInAgain()
        return Request.Builder().url(apiUrl + path).header("Authorization", "Bearer $bearer")
    }

    private suspend fun <T> exchange(
        request: Request,
        read: (okhttp3.Response) -> T,
    ): T =
        try {
            http.await(request, ioDispatcher, read)
        } catch (error: IOException) {
            throw AccountProblem.offline(error)
        }

    private fun encoded(text: String): String = URLEncoder.encode(text, Charsets.UTF_8.name()).replace("+", "%20")
}
