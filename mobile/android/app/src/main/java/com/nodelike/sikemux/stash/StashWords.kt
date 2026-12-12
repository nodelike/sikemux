package com.nodelike.sikemux.stash

import com.nodelike.sikemux.core.URIS
import com.nodelike.sikemux.core.formatAgeShort
import java.util.Locale

private val MENTION = Regex("(^|\\s)&(\\S*)$")
private val SCHEME = Regex("^[a-z]+://", RegexOption.IGNORE_CASE)
private val WEB_SCHEME = Regex("^https?://")
private val WORD_BREAKS = Regex("[\\s&]+")
private const val CHIP_TITLE_MOST = 80
private const val KILO = 1024.0

val StashKind.carriesFile: Boolean
    get() = this == StashKind.Image || this == StashKind.Video || this == StashKind.File

fun siteOf(url: String): String = url.replace(SCHEME, "").split('/', '?', '#').firstOrNull() ?: url

/** What an item is called in a list: a page's title, a text's or prompt's first line, or a file's name. */
val StashItem.title: String
    get() =
        when (kind) {
            StashKind.Link -> preview?.title?.takeIf { it.isNotEmpty() } ?: url.orEmpty().replace(WEB_SCHEME, "")
            StashKind.Text, StashKind.Prompt -> text.orEmpty().trim().lineSequence().firstOrNull().orEmpty()
            else -> name ?: "file"
        }

/** The line under it: where a link goes or what the item is, then how long ago it was stashed. */
fun StashItem.place(nowMs: Long): String {
    val what =
        when (kind) {
            StashKind.Link -> preview?.site?.takeIf { it.isNotEmpty() } ?: siteOf(url.orEmpty())
            StashKind.Text -> "Text"
            StashKind.Prompt ->
                when (val files = attachments.orEmpty().size) {
                    0 -> "Prompt"
                    1 -> "Prompt · 1 file"
                    else -> "Prompt · $files files"
                }
            else -> formatBytes(size ?: 0)
        }
    val at = instantOf(createdAt)?.toEpochMilli() ?: return what
    val age = formatAgeShort(at, nowMs)
    return "$what · ${if (age == "now") "just now" else age}"
}

fun formatBytes(bytes: Long): String {
    if (bytes < KILO) return "$bytes B"
    val units = listOf("KB", "MB", "GB")
    var value = bytes / KILO
    var unit = 0
    while (value >= KILO && unit < units.lastIndex) {
        value /= KILO
        unit++
    }
    return if (value < 10) {
        String.format(
            Locale.US,
            "%.1f %s",
            value,
            units[unit],
        )
    } else {
        "${value.toInt()} ${units[unit]}"
    }
}

/** What follows an `&` that starts the last word of `draft`, or null when there is none. */
fun stashQuery(draft: String): String? = MENTION.find(draft)?.groupValues?.get(2)

/** `draft` without the `&` word it ends with. */
fun withoutQuery(draft: String): String = draft.replace(MENTION, "$1").trimEnd()

/** The items whose title, note, link or text holds every word of `query`, ignoring case. */
fun stashMatches(
    items: List<StashItem>,
    query: String,
): List<StashItem> {
    val words = query.lowercase().split(WORD_BREAKS).filter { it.isNotEmpty() }
    return items.filter { item ->
        val said =
            listOfNotNull(item.title, item.note, item.url, item.text, item.preview?.site)
                .filter { it.isNotEmpty() }
                .joinToString(" ")
                .lowercase()
        words.all { it in said }
    }
}

/** A stashed link or text as a chat's draft holds it: a chip in every app, sent with the message. */
data class ContextChip(
    val uri: String,
    val title: String,
    val text: String,
)

fun StashItem.contextChip(): ContextChip {
    if (kind == StashKind.Link) {
        val link = url.orEmpty()
        val heading = preview?.title?.takeIf { it.isNotEmpty() } ?: link
        return ContextChip(
            link,
            heading,
            listOfNotNull(heading, link, preview?.description).filter {
                it.isNotEmpty()
            }.joinToString("\n\n"),
        )
    }
    return ContextChip("${URIS.STASH_URI}$id", title.take(CHIP_TITLE_MOST), text.orEmpty())
}
