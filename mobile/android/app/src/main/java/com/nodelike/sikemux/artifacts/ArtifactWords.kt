package com.nodelike.sikemux.artifacts

import com.nodelike.sikemux.core.formatAgeShort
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
    const val COULD_NOT_KEEP = "Could not keep artifact"
    const val COULD_NOT_LET_GO = "Could not let go"
    const val KEEP = "Keep artifact"
    const val KEPT_SHARED = "Kept while it is shared"
    const val KEPT = "Kept, tap to let it go"
    const val WILL_EXPIRE = "Will expire"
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
    const val WHO_CAN_VIEW = "Who can view"
    const val LASTS = "Link lasts"
    const val ACCOUNTS = "Sikemux accounts"
    const val ANYONE = "Anyone with link"
    const val ANYONE_EXPLAINER = "Anyone with the link can view this artifact, without signing in."
    const val ACCOUNTS_EXPLAINER = "Only people signed in to Sikemux with the link can view this artifact."
    const val SEALED =
        "The artifact stays sealed with the key in the link and is kept while shared. " +
            "Link previews show its title and your name — never your email."
    const val WITH_ASK = "with its ask"

    fun noneIn(project: String): String = "No artifacts in $project."

    fun endsIn(
        atMs: Long,
        nowMs: Long,
    ): String = "Ends in ${timeLeft(atMs - nowMs)}"

    fun keepTitle(
        life: ArtifactLife,
        nowMs: Long,
    ): String =
        when (life) {
            ArtifactLife.Kept -> KEPT
            ArtifactLife.WithAsk -> "Keep artifact, expires a day after its ask settles"
            is ArtifactLife.Goes -> "Keep artifact, expires in ${timeLeft(life.atMs - nowMs)}"
        }

    fun lifeCompact(
        item: ArtifactItem,
        nowMs: Long,
    ): String {
        val shared = item.shared
        if (shared != null) return "${leftShort(shared.expiresAt, nowMs)} left"
        return when (val life = item.life) {
            ArtifactLife.Kept -> formatAgeShort(item.shownAtMs, nowMs)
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

    fun timeLeft(leftMs: Long): String {
        val minutes = (leftMs / MINUTE_MS).coerceAtLeast(1)
        val hours = minutes / MINUTES_PER_HOUR
        return when {
            hours < 1 -> "$minutes min"
            hours == 1L -> "1 hour"
            hours < HOURS_AS_HOURS -> "$hours hours"
            else -> "${hours / HOURS_PER_DAY} days"
        }
    }

    private const val MINUTE_MS = 60_000L
    private const val MINUTES_PER_HOUR = 60L
    private const val HOURS_PER_DAY = 24L
    private const val HOURS_AS_HOURS = 48L
}
