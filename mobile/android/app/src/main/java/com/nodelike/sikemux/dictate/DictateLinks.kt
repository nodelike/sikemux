package com.nodelike.sikemux.dictate

import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.net.Uri
import com.nodelike.sikemux.BuildConfig
import com.nodelike.sikemux.voice.DictateRequest

internal const val SOURCE_TILE = "qs_tile"
internal const val SOURCE_WIDGET = "widget"
internal const val SOURCE_SHORTCUT = "shortcut"

private const val HOST = "dictate"
private const val CORE = "core"
private const val PROJECT = "project"
private const val SOURCE = "source"

/** Opens the dictation sheet itself, never another app or the main screen. */
fun dictateIntent(
    context: Context,
    request: DictateRequest,
): Intent {
    val link =
        Uri.Builder()
            .scheme(BuildConfig.URL_SCHEME)
            .authority(HOST)
            .apply {
                request.core?.let { appendQueryParameter(CORE, it) }
                request.project?.let { appendQueryParameter(PROJECT, it) }
                request.source?.let { appendQueryParameter(SOURCE, it) }
            }.build()
    return Intent(Intent.ACTION_VIEW, link, context, DictateActivity::class.java)
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP)
}

internal fun dictatePendingIntent(
    context: Context,
    source: String,
): PendingIntent =
    PendingIntent.getActivity(
        context,
        source.hashCode(),
        dictateIntent(context, DictateRequest(source = source)),
        PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
    )

internal fun Intent.dictateRequest(): DictateRequest {
    val link = data?.takeIf { it.isHierarchical && it.host == HOST } ?: return DictateRequest()

    fun read(key: String): String? = link.getQueryParameter(key)?.takeIf(String::isNotBlank)
    return DictateRequest(core = read(CORE), project = read(PROJECT), source = read(SOURCE))
}
