package com.nodelike.sikemux.stash

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/**
 * Stashes each item in turn, reporting the share of the whole sent so far, each file weighing its bytes
 * and anything else one byte.
 */
suspend fun stashAll(
    api: StashApi,
    intake: StashIntake,
    items: List<Outgoing>,
    note: String?,
    target: StashTarget?,
    onProgress: (Float) -> Unit,
): List<StashItem> {
    val weights = items.map { if (it is Outgoing.Upload) it.file.size.coerceAtLeast(1) else 1L }
    val total = weights.sum().toFloat()
    var done = 0L
    return items.mapIndexed { index, item ->
        val stashed = stashOne(api, intake, item, note, target)
        done += weights[index]
        onProgress(done / total)
        stashed
    }
}

private suspend fun stashOne(
    api: StashApi,
    intake: StashIntake,
    item: Outgoing,
    note: String?,
    target: StashTarget?,
): StashItem {
    val file =
        when {
            item is Outgoing.Upload -> item.file
            item is Outgoing.Text && item.text.length > MOST_TEXT ->
                withContext(
                    Dispatchers.IO,
                ) { intake.asFile(item.text) }
            else -> null
        }
    val bytes = file?.file
    return when {
        file != null && bytes != null -> api.upload(bytes, file.name, file.mime, note, target)
        item is Outgoing.Link -> api.add(StashAdd(kind = StashKind.LINK, url = item.url, note = note, target = target))
        item is Outgoing.Text ->
            api.add(
                StashAdd(kind = StashKind.TEXT, text = item.text, note = note, target = target),
            )
        else -> error("A file too big to stash was sent")
    }
}
