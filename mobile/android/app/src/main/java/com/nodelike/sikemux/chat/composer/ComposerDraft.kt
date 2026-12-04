package com.nodelike.sikemux.chat.composer

import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import com.nodelike.sikemux.core.ChatContext
import com.nodelike.sikemux.core.ChatDraft
import com.nodelike.sikemux.core.DraftExtra
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.SetDraftParams
import com.nodelike.sikemux.core.URIS
import com.nodelike.sikemux.core.call
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.sikemux_mobile.ConnectionInterface
import java.io.File

data class TakenOut(
    val text: String,
    val files: List<Attachment>,
    val named: Named,
)

private data class ImageTag(
    val written: String,
    val id: String,
    val label: String,
)

// What the composer holds for the chat's next message, saved as the chat's own draft on the host.
@Stable
class ComposerDraft(
    core: String,
    private val agentId: String,
    private val scope: CoroutineScope,
    private val store: DraftStore,
    private val held: () -> ChatDraft?,
    private val live: () -> ConnectionInterface?,
) {
    internal var ioDispatcher: CoroutineDispatcher = Dispatchers.IO
    var text by mutableStateOf("")
        private set
    var externalVersion by mutableIntStateOf(0)
        private set
    internal var externalCaret: Int? = null
        private set
    internal var onExternalEdit: ((String, Int?) -> Unit)? = null
    var attachments by mutableStateOf(emptyList<Attachment>())
    var chips by mutableStateOf(emptyList<ChatContext>())
        private set
    var tokens by mutableStateOf(emptyList<TextToken>())
        private set

    private var tracked = emptyMap<String, ChatContext>()
    private var rev: Long? = null
    private var edits = 0
    private var saving: Job? = null
    private val key = "$core-$agentId"

    val uploading: Boolean get() = attachments.any { it.upload == Upload.Sending }

    private val unsaved: UnsavedDraft?
        get() =
            if (edits == 0) {
                null
            } else {
                UnsavedDraft(
                    text = text,
                    attachments = attachments.map { it.copy(upload = null, problem = null) },
                    chips = chips,
                    tokens = Mentions.kept(text, tokens),
                    tracked = liveTracked(),
                    rev = rev,
                )
            }

    init {
        store.load(key)?.let { kept ->
            text = kept.text
            attachments = kept.attachments.filter { it.path != null || File(it.uri).exists() }
            tokens = Mentions.tokens(kept.text, kept.tokens)
            tracked = kept.tracked
            chips = kept.chips
            rev = kept.rev
            edits = 1
        }
    }

    fun write(next: String) {
        if (next == text) return
        applyEdit(next)
        bumpExternal()
    }

    // Applies an edit coming directly from the text field without triggering an async echo-back into the field.
    internal fun syncFromField(next: String): String {
        if (next == text) return text
        applyEdit(next)
        return text
    }

    private fun applyEdit(next: String) {
        val tagged = tokens.map { it.id }.filter { it.startsWith(Mentions.IMAGE) }.toSet()
        val edited = Mentions.edit(text, next, tokens)
        text = edited.text
        tokens = edited.tokens
        val kept = tokens.map { it.id }.toSet()
        // Deleting a picture's tag takes the picture off the message, as on the Mac.
        (tagged - kept).forEach { detach(it.removePrefix(Mentions.IMAGE)) }
        edited()
    }

    private fun bumpExternal(caret: Int? = null) {
        externalCaret = caret
        externalVersion += 1
        onExternalEdit?.invoke(text, caret)
    }

    // Writes what was picked from the mention menu over the word from `start` that asked for it, as a chip when it
    // is one.
    fun mention(
        start: Int,
        written: String,
        id: String? = null,
        label: String? = null,
        context: ChatContext? = null,
    ) {
        val before = text.substring(0, start.coerceAtMost(text.length))
        val kept = tokens.filter { it.end <= start }.toMutableList()
        if (id != null) kept.add(TextToken(start, start + written.length, id, label))
        tokens = kept
        if (context != null && id == null && chips.none { it.uri == context.uri }) chips = chips + context
        text = if (written.isEmpty()) before else "$before$written "
        bumpExternal()
        edited()
    }

    // Keeps what the issue or pull request chip `id` sends, once the host has read it.
    fun track(
        id: String,
        context: ChatContext,
    ) {
        if (tokens.none { it.id == id }) return
        tracked = tracked + (id to context)
        edited()
    }

    // Adds what was picked, leaving out what the host would refuse, and names each new picture in the words at `caret`
    // as `[Image #n]`, where the host puts it; answers why some was left out.
    fun attach(
        picked: List<Attachment>,
        caret: Int? = null,
    ): String? {
        val fitting = Uploads.fitting(attachments.size, picked)
        val tags = mutableListOf<ImageTag>()
        val next = attachments.toMutableList()
        for (file in fitting.fits) {
            next.add(file)
            if (file.kind == AttachmentKind.Image) {
                tags.add(ImageTag("[Image #${next.size}]", Mentions.IMAGE + file.id, "Image ${next.size}"))
            }
        }
        attachments = next
        if (tags.isNotEmpty()) insert(tags, (caret ?: text.length).coerceIn(0, text.length))
        edited()
        return fitting.notice
    }

    private fun insert(
        tags: List<ImageTag>,
        at: Int,
    ) {
        val before = text.substring(0, at)
        val after = text.substring(at)
        val lead = if (before.lastOrNull()?.isWhitespace() != false) "" else " "
        val trail = if (after.firstOrNull()?.isWhitespace() == true) "" else " "
        var start = at + lead.length
        val placed =
            tags.mapIndexed { index, tag ->
                if (index > 0) start += 1
                TextToken(start, start + tag.written.length, tag.id, tag.label).also { start = it.end }
            }
        val inserted = lead + tags.joinToString(" ") { it.written } + trail
        val next = before + inserted + after
        val moved = Mentions.edit(text, next, tokens).tokens
        text = next
        tokens = (moved + placed).sortedBy { it.start }
        bumpExternal(before.length + inserted.length)
    }

    fun removeChip(uri: String) {
        chips = chips.filterNot { it.uri == uri }
        edited()
    }

    // Answers whether it could, which it cannot while a file is going up.
    fun removeAttachment(id: String): Boolean {
        if (uploading) return false
        val before = text
        detach(id)
        if (text != before) bumpExternal()
        edited()
        return true
    }

    // Takes the file `id` off the message with its tags, and counts the later pictures down so their tags still name
    // them.
    private fun detach(id: String) {
        attachments = attachments.filterNot { it.id == id }
        val next = StringBuilder(text)
        val kept = mutableListOf<TextToken>()
        var shift = 0
        for (token in tokens.sortedBy { it.start }) {
            val start = token.start + shift
            val end = token.end + shift
            if (token.id == Mentions.IMAGE + id) {
                next.delete(start, end)
                shift -= end - start
                continue
            }
            val number = attachments.indexOfFirst { Mentions.IMAGE + it.id == token.id } + 1
            if (token.id.startsWith(Mentions.IMAGE) && number > 0) {
                val written = "[Image #$number]"
                next.replace(start, end, written)
                shift += written.length - (end - start)
                kept.add(token.copy(start = start, end = start + written.length, label = "Image $number"))
            } else {
                kept.add(token.copy(start = start, end = end))
            }
        }
        text = next.toString()
        tokens = kept
    }

    fun patch(
        id: String,
        change: (Attachment) -> Attachment,
    ) {
        attachments = attachments.map { if (it.id == id) change(it) else it }
    }

    // Builds the outgoing message without clearing the draft, so a waiting send can be written down first.
    fun peekOut(message: String): TakenOut {
        val named = Mentions.outgoing(text, tokens, tracked)
        val written = withContext(message, chips.filter { it.text.isNotEmpty() })
        return TakenOut(written, attachments, named.copy(context = named.context + chips.filter { it.text.isEmpty() }))
    }

    fun clearTaken() {
        attachments = emptyList()
        chips = emptyList()
        tokens = emptyList()
        tracked = emptyMap()
        edited()
    }

    fun takeOut(message: String): TakenOut = peekOut(message).also { clearTaken() }

    // Puts `texts` and `files` back before what the composer holds now.
    fun putBack(
        texts: List<String>,
        files: List<Attachment>,
    ) {
        val next = (texts + text).filter { it.isNotEmpty() }.joinToString("\n\n")
        val changed = next != text
        text = next
        tokens = emptyList()
        attachments = files + attachments
        if (changed) bumpExternal()
    }

    // Empties the draft once the host holds it elsewhere, such as in the stash.
    fun clear() {
        val changed = text.isNotEmpty()
        text = ""
        attachments = emptyList()
        chips = emptyList()
        tokens = emptyList()
        tracked = emptyMap()
        if (changed) bumpExternal()
    }

    // Saves the draft on the host now, answering whether everything written here is saved.
    suspend fun saveNow(): Boolean {
        saving?.cancel()
        save()
        return edits == 0
    }

    // The draft changed here: it is saved on the host once typing rests.
    fun edited() {
        edits += 1
        saving?.cancel()
        saving =
            scope.launch {
                delay(REST_MS)
                val snapshot = unsaved
                if (snapshot != null) withContext(ioDispatcher) { store.save(key, snapshot) }
                save()
            }
    }

    // Writes down what is not saved on the host yet, so it outlives the app quitting.
    fun keep() {
        val snapshot = unsaved ?: return
        store.save(key, snapshot)
    }

    // Saves the draft as the chat's own on the host, naming the revision last taken in, so the host keeps whatever it
    // put in the draft since. A save that fails waits for the next change or attach.
    private suspend fun save() {
        val connection = live()
        if (edits == 0 || uploading || connection == null) return
        val counted = edits
        val seenRev = held()?.rev
        val paths = Uploads.paths(attachments)
        val liveTracked = liveTracked()
        val extra =
            DraftExtra(
                tokens = if (tokens.isEmpty()) null else Mentions.kept(text, hostTokens()),
                attachments = paths.ifEmpty { null },
                context = chips.ifEmpty { null },
                tracked = liveTracked.ifEmpty { null },
            )
        try {
            connection.call(PhoneCall.SetDraft, SetDraftParams(URIS.CHAT_DRAFT + agentId, text, extra, rev))
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (_: Exception) {
            return
        }
        if (edits != counted) return
        val currentRev = rev
        if (seenRev != null && (currentRev == null || seenRev > currentRev)) rev = seenRev
        edits = 0
        takeIn()
        withContext(ioDispatcher) { store.clear(key) }
    }

    // The tags as the host names them, a picture by where the host keeps it; one not there yet stays plain words.
    private fun hostTokens(): List<TextToken> =
        tokens.mapNotNull { token ->
            if (!token.id.startsWith(Mentions.IMAGE)) return@mapNotNull token
            val id = token.id.removePrefix(Mentions.IMAGE)
            attachments.firstOrNull { it.id == id }?.path?.let { token.copy(id = Mentions.IMAGE + it) }
        }

    private fun liveTracked(): Map<String, ChatContext> = tracked.filterKeys { key -> tokens.any { it.id == key } }

    // Takes in the host's draft, unless changes made here are still to be saved over it.
    fun takeIn() {
        if (edits != 0) return
        val host = held()
        val hostRev = host?.rev
        val currentRev = rev
        if (hostRev == currentRev) return
        if (hostRev != null && currentRev != null && hostRev <= currentRev) return
        val extra = host?.extra
        val kept = attachments.mapNotNull { file -> file.path?.let { it to file } }.toMap()
        val previous = text
        rev = hostRev
        text = host?.text.orEmpty()
        tracked = extra?.tracked.orEmpty()
        chips = extra?.context.orEmpty()
        attachments =
            extra?.attachments.orEmpty().map { kept[it] ?: Attachment.onHost(it) } +
            attachments.filter { it.path == null }
        val byPath = attachments.mapNotNull { file -> file.path?.let { it to file.id } }.toMap()
        tokens =
            Mentions.tokens(text, extra?.tokens).map { token ->
                val id = byPath[token.id.removePrefix(Mentions.IMAGE)]
                if (token.id.startsWith(Mentions.IMAGE) && id != null) token.copy(id = Mentions.IMAGE + id) else token
            }
        if (text != previous) bumpExternal()
    }

    companion object {
        private const val REST_MS = 600L

        // `text` with the words of each text chip after it, as the host reads them.
        fun withContext(
            text: String,
            chips: List<ChatContext>,
        ): String = (listOf(text) + chips.map { it.text }).filter { it.isNotEmpty() }.joinToString("\n\n")
    }
}
