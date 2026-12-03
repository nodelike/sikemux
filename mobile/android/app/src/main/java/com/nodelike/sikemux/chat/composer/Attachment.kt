package com.nodelike.sikemux.chat.composer

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.core.LIMITS
import com.nodelike.sikemux.core.problemOf
import kotlinx.coroutines.CancellationException
import kotlinx.serialization.Serializable

@Serializable
enum class AttachmentKind { Image, File }

@Serializable
enum class Upload { Sending, Failed }

// A photo or file picked on this phone for the next message. `uri` is where this phone reads it, `path` where
// the host keeps it once it is there.
@Immutable
@Serializable
data class Attachment(
    val id: String,
    val kind: AttachmentKind,
    val name: String,
    val mime: String,
    val uri: String,
    val size: Long,
    val path: String? = null,
    val upload: Upload? = null,
    val problem: String? = null,
    val stashId: String? = null,
) {
    val onHostOnly: Boolean get() = path != null && uri == path

    val shownPath: String get() = path ?: uri

    companion object {
        private val pictures = setOf("jpg", "jpeg", "png", "gif", "webp", "heic", "heif")

        fun onHost(path: String): Attachment {
            val name = path.substringAfterLast('/')
            val extension = name.substringAfterLast('.', "").lowercase()
            return Attachment(
                id = "draft:$path",
                kind = if (extension in pictures) AttachmentKind.Image else AttachmentKind.File,
                name = name,
                mime = "application/octet-stream",
                uri = path,
                size = 0,
                path = path,
            )
        }
    }
}

data class Fitting(
    val fits: List<Attachment>,
    val notice: String?,
)

data class Uploaded(
    val sent: List<Attachment>?,
    val problem: String?,
)

object Uploads {
    private const val MEGABYTE = 1024 * 1024

    // What of `picked` the host would take beside the `held` files already picked, and why the rest were left out.
    fun fitting(
        held: Int,
        picked: List<Attachment>,
    ): Fitting {
        val (small, tooBig) = picked.partition { it.path != null || it.size <= LIMITS.MAX_ATTACHMENT_BYTES }
        val room = (LIMITS.MAX_ATTACHMENTS.toInt() - held).coerceAtLeast(0)
        val fits = small.take(room)
        if (tooBig.isNotEmpty()) {
            val names = tooBig.joinToString(", ") { it.name }
            val limit = LIMITS.MAX_ATTACHMENT_BYTES / MEGABYTE
            val verb = if (tooBig.size == 1) "is" else "are"
            return Fitting(fits, "$names $verb over $limit MB, too big to send")
        }
        val notice = if (small.size > room) "a message takes at most ${LIMITS.MAX_ATTACHMENTS} files" else null
        return Fitting(fits, notice)
    }

    fun paths(attachments: List<Attachment>): List<String> = attachments.mapNotNull { it.path }

    // Puts each file the host does not have yet on it, one at a time, marking each as it goes. Answers them all
    // once every one got there, or no list when one did not.
    suspend fun each(
        attachments: List<Attachment>,
        put: suspend (Attachment) -> String,
        mark: (String, (Attachment) -> Attachment) -> Unit,
    ): Uploaded {
        val waiting = attachments.filter { it.path == null }
        waiting.forEach { file -> mark(file.id) { it.copy(upload = Upload.Sending, problem = null) } }
        val sent = attachments.toMutableList()
        var failure: String? = null
        for (file in waiting) {
            try {
                val path = put(file)
                val at = sent.indexOfFirst { it.id == file.id }
                if (at >= 0) sent[at] = sent[at].copy(path = path)
                mark(file.id) { it.copy(upload = null, path = path) }
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (error: Exception) {
                val why = problemOf(error)
                failure = failure ?: why
                mark(file.id) { it.copy(upload = Upload.Failed, problem = why) }
            }
        }
        return if (failure == null) Uploaded(sent, null) else Uploaded(null, failure)
    }
}
