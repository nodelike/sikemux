package com.nodelike.sikemux.stash

import android.content.Context
import android.content.Intent
import android.database.Cursor
import android.net.Uri
import android.os.Build
import android.provider.OpenableColumns
import androidx.compose.runtime.Immutable
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.util.UUID

/** A file another app shared, copied into the cache since the right to read it ends with the intent. */
@Immutable
data class SharedFile(
    val file: File?,
    val name: String,
    val mime: String,
    val size: Long,
) {
    val tooBig: Boolean get() = file == null || size > MOST_FILE_BYTES
}

@Immutable
data class Shared(
    val text: String?,
    val subject: String?,
    val files: List<SharedFile>,
) {
    val empty: Boolean get() = text.isNullOrBlank() && files.isEmpty()
}

/** One item a share stashes. */
@Immutable
sealed interface Outgoing {
    data class Link(
        val url: String,
        val title: String?,
    ) : Outgoing

    data class Text(val text: String) : Outgoing

    data class Upload(val file: SharedFile) : Outgoing

    val tooBig: Boolean get() = this is Upload && file.tooBig
}

const val MOST_FILE_BYTES = 25L * 1024 * 1024
const val MOST_TEXT = 16_000

private val LINK = Regex("https?://[^\\s<>\"]+", RegexOption.IGNORE_CASE)

/** Words around a link up to this long read as its title, as a browser shares "Title https://…". */
private const val TITLE_MOST = 300
private const val COPY_BUFFER = 64 * 1024

/** What was shared, as the items it stashes: each file, then the text, or the link in it. */
fun Shared.outgoing(): List<Outgoing> {
    val items = files.map<SharedFile, Outgoing> { Outgoing.Upload(it) }.toMutableList()
    val said = text?.trim()?.takeIf { it.isNotEmpty() } ?: return items
    val link = LINK.find(said)?.value
    val around = link?.let { said.replace(it, "").trim() }.orEmpty()
    val heading = subject?.trim()?.takeIf { it.isNotEmpty() }
    when {
        link != null && around.length <= TITLE_MOST ->
            items +=
                Outgoing.Link(
                    link,
                    heading ?: around.takeIf {
                        it.isNotEmpty()
                    },
                )
        files.isEmpty() || said != heading -> items += Outgoing.Text(said)
    }
    return items
}

fun Intent.isShare(): Boolean = action == Intent.ACTION_SEND || action == Intent.ACTION_SEND_MULTIPLE

/** Reads what another app shared through the share menu from the intent that opened the share screen. */
class StashIntake(private val context: Context) {
    fun read(intent: Intent): Shared =
        Shared(
            text = intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString(),
            subject = intent.getStringExtra(Intent.EXTRA_SUBJECT),
            files = streams(intent).mapNotNull { copy(it, intent.type) },
        )

    /** Text longer than the server takes as text goes as a text file. */
    fun asFile(text: String): SharedFile {
        val file = File(sharedFolder(), "Shared text.txt")
        file.writeText(text)
        return SharedFile(file, file.name, "text/plain", file.length())
    }

    private fun streams(intent: Intent): List<Uri> {
        val found = mutableListOf<Uri>()
        if (intent.action == Intent.ACTION_SEND_MULTIPLE) {
            many(intent)?.let(found::addAll)
        } else {
            one(intent)?.let(found::add)
        }
        if (found.isEmpty()) {
            intent.clipData?.let { clip -> (0 until clip.itemCount).mapNotNullTo(found) { clip.getItemAt(it).uri } }
        }
        return found.distinct()
    }

    @Suppress("DEPRECATION")
    private fun many(intent: Intent): List<Uri>? =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            intent.getParcelableArrayListExtra(Intent.EXTRA_STREAM, Uri::class.java)
        } else {
            intent.getParcelableArrayListExtra(Intent.EXTRA_STREAM)
        }

    @Suppress("DEPRECATION")
    private fun one(intent: Intent): Uri? =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            intent.getParcelableExtra(Intent.EXTRA_STREAM, Uri::class.java)
        } else {
            intent.getParcelableExtra(Intent.EXTRA_STREAM)
        }

    /** The file at `uri` in the cache, or one too large to stash with only its name and size. */
    private fun copy(
        uri: Uri,
        shared: String?,
    ): SharedFile? {
        val (name, size) = describe(uri) ?: return null
        val mime =
            try {
                context.contentResolver.getType(uri)
            } catch (_: SecurityException) {
                return null
            } ?: shared?.takeUnless { it.endsWith("/*") } ?: "application/octet-stream"
        if (size > MOST_FILE_BYTES) return SharedFile(null, name, mime, size)
        val folder = sharedFolder()
        val target = File(folder, safeName(name))
        return try {
            if (!target.canonicalPath.startsWith(folder.canonicalPath + File.separator)) {
                folder.deleteRecursively()
                return null
            }
            val copied = copyAtMost(uri, target) ?: return null.also { folder.deleteRecursively() }
            if (copied > MOST_FILE_BYTES) {
                folder.deleteRecursively()
                SharedFile(null, name, mime, copied)
            } else {
                SharedFile(target, name, mime, copied)
            }
        } catch (_: SecurityException) {
            folder.deleteRecursively()
            null
        } catch (_: IOException) {
            folder.deleteRecursively()
            null
        }
    }

    private fun describe(uri: Uri): Pair<String, Long>? {
        val fallback = uri.lastPathSegment?.substringAfterLast('/') ?: "file"
        val columns = arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)
        return try {
            val cursor = context.contentResolver.query(uri, columns, null, null, null)
            cursor?.use { it.nameAndSize(fallback) } ?: (fallback to -1L)
        } catch (_: SecurityException) {
            null
        } catch (_: IllegalArgumentException) {
            null
        }
    }

    private fun Cursor.nameAndSize(fallback: String): Pair<String, Long> {
        if (!moveToFirst()) return fallback to -1L
        return (getString(0) ?: fallback) to (if (isNull(1)) -1L else getLong(1))
    }

    private fun copyAtMost(
        uri: Uri,
        target: File,
    ): Long? {
        val input = context.contentResolver.openInputStream(uri) ?: return null
        return input.use { source -> target.outputStream().use { sink -> copyAtMost(source, sink) } }
    }

    /** Stops just past the most a file may be, so an endless stream cannot fill the phone. */
    private fun copyAtMost(
        source: InputStream,
        sink: OutputStream,
    ): Long {
        val buffer = ByteArray(COPY_BUFFER)
        var copied = 0L
        while (copied <= MOST_FILE_BYTES) {
            val read = source.read(buffer)
            if (read < 0) break
            copied += read
            sink.write(buffer, 0, read)
        }
        return copied
    }

    private fun sharedFolder(): File = File(context.cacheDir, "shared/${UUID.randomUUID()}").apply { mkdirs() }

    companion object {
        fun safeName(name: String): String =
            name
                .substringAfterLast('/')
                .substringAfterLast('\\')
                .replace('\u0000', '_')
                .trim()
                .takeIf { it.isNotEmpty() && it != "." && it != ".." }
                ?: "file"
    }
}
