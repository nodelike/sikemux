package com.nodelike.sikemux.artifacts

import kotlin.math.roundToLong

object ArtifactWords {
    const val TAB_TITLE = "Artifacts"
    const val ARTIFACT = "Artifact"
    const val BACK = "Back"
    const val SEARCH = "Search artifacts…"
    const val LOADING_LIST = "Loading artifacts…"
    const val LOADING_PAGE = "Loading artifact…"
    const val NONE_YET = "No artifacts yet."
    const val NONE_MATCH = "No artifacts match."
    const val TIMED_OUT = "Timed out loading artifact."
    const val COULD_NOT_LOAD = "The host sent no artifact."
    const val TRY_AGAIN = "Try again"
    const val COULD_NOT_PIN = "Could not pin artifact"
    const val COULD_NOT_UNPIN = "Could not unpin artifact"
    const val COULD_NOT_SHARE = "Could not share artifact"
    const val PIN = "Pin to top"
    const val UNPIN = "Unpin"
    const val PINNED = "Pinned to top"
    const val UNPINNED = "Unpinned"
    const val SHARE = "Share"
    const val SHARED = "Shared"
    const val SHARE_LINK = "Share link"
    const val CREATE_LINK = "Create link"
    const val CREATING_LINK = "Creating link…"
    const val STOP_SHARING = "Stop sharing"
    const val STOPPING = "Stopping…"
    const val LINK_READY = "Link ready"
    const val COPIED = "Link copied"
    const val COPY_LINK = "Copy link"
    const val LINK_FOR = "Link"
    const val ANYONE_EXPLAINER = "Anyone with the link can view this artifact, without signing in."
    const val SEALED =
        "The artifact stays sealed with the key in the link and stays shared until you stop sharing. " +
            "Link previews show its title and your name — never your email."
    const val STAYS_SHARED = "Stays shared until you stop sharing"
    const val WITH_ASK = "with its ask"
    const val VERSIONS = "Versions"
    const val LOADING_VERSIONS = "Loading versions…"
    const val NO_OTHER_VERSIONS = "No other versions saved."
    const val LATEST = "Latest"
    const val RETURN_TO_LATEST = "Return to latest"

    fun viewingVersion(
        version: Long,
        total: Long,
    ): String = "Viewing v$version of $total"

    fun versionLabel(
        version: Long,
        total: Long,
    ): String = "Version $version of $total"

    fun agoShort(
        atMs: Long,
        nowMs: Long,
    ): String {
        val elapsedMs = (nowMs - atMs).coerceAtLeast(0L)
        if (elapsedMs < MINUTE_MS) return "now"
        val minutes = (elapsedMs.toDouble() / MINUTE_MS).roundToLong()
        if (minutes < MINUTES_PER_HOUR) return "${minutes}m ago"
        val hours = (minutes.toDouble() / MINUTES_PER_HOUR).roundToLong()
        if (hours < HOURS_AS_HOURS) return "${hours}h ago"
        val days = (hours.toDouble() / HOURS_PER_DAY).roundToLong()
        return "${days}d ago"
    }

    fun noneIn(project: String): String = "No artifacts in $project."

    fun lifeCompact(
        item: ArtifactItem,
        nowMs: Long,
    ): String {
        if (item.shared != null) return SHARED.lowercase()
        return when (val life = item.life) {
            ArtifactLife.WithAsk -> WITH_ASK
            is ArtifactLife.Goes -> "${leftShort(life.atMs, nowMs)} left"
        }
    }

    fun leftShort(
        atMs: Long,
        nowMs: Long,
    ): String {
        val leftMs = (atMs - nowMs).coerceAtLeast(0L)
        val minutes = (leftMs.toDouble() / MINUTE_MS).roundToLong().coerceAtLeast(1L)
        if (minutes < MINUTES_PER_HOUR) return "${minutes}m"
        val hours = (minutes.toDouble() / MINUTES_PER_HOUR).roundToLong()
        if (hours < HOURS_AS_HOURS) return "${hours}h"
        val days = (hours.toDouble() / HOURS_PER_DAY).roundToLong()
        return "${days}d"
    }

    private const val MINUTE_MS = 60_000L
    private const val MINUTES_PER_HOUR = 60L
    private const val HOURS_PER_DAY = 24L
    private const val HOURS_AS_HOURS = 48L
}
