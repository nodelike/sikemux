package com.nodelike.sikemux.chat.composer

import android.content.ActivityNotFoundException
import android.content.Context
import android.graphics.Bitmap
import android.graphics.ImageDecoder
import android.net.Uri
import android.provider.OpenableColumns
import android.webkit.MimeTypeMap
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.core.content.FileProvider
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SheetMenuItem
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.File
import java.io.IOException
import java.util.UUID
import kotlin.math.max
import kotlin.math.roundToInt

// Where a message's photos and files come from: the camera, the system's photo picker, the Files app, or the stash.
// Stays composed while hidden, so what the system screens answer still lands after the sheet has gone.
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AttachSheet(
    shown: Boolean,
    room: Int,
    onDismissRequest: () -> Unit,
    onAttach: (List<Attachment>) -> Unit,
    onProblem: (String) -> Unit,
    onPickFromStash: (() -> Unit)? = null,
    onStashPrompt: (() -> Unit)? = null,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val roomNow by rememberUpdatedState(room)
    var shot by rememberSaveable { mutableStateOf<String?>(null) }
    val bring: (suspend () -> List<Attachment>) -> Unit = { work ->
        scope.launch {
            try {
                val picked = withContext(Dispatchers.IO) { work() }
                if (picked.isNotEmpty()) onAttach(picked.take(roomNow))
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (error: Exception) {
                onProblem("could not pick: ${problemOf(error)}")
            }
        }
    }
    val photos =
        rememberLauncherForActivityResult(ActivityResultContracts.PickMultipleVisualMedia(max(2, room))) { uris ->
            if (uris.isNotEmpty()) bring { uris.take(roomNow).map { Picked.photo(context, it) } }
        }
    val files =
        rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris ->
            if (uris.isNotEmpty()) bring { uris.take(roomNow).map { Picked.file(context, it) } }
        }
    val camera =
        rememberLauncherForActivityResult(ActivityResultContracts.TakePicture()) { taken ->
            val file = shot?.let(::File) ?: return@rememberLauncherForActivityResult
            shot = null
            if (taken) {
                bring { listOf(Picked.photo(context, Uri.fromFile(file)).also { file.delete() }) }
            } else {
                file.delete()
            }
        }
    val leave: (() -> Unit) -> Unit = { open ->
        onDismissRequest()
        try {
            open()
        } catch (_: ActivityNotFoundException) {
            onProblem("this phone has nothing to pick with")
        }
    }
    if (!shown) return
    SikemuxSheet(onDismissRequest = onDismissRequest) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            modifier = Modifier.padding(horizontal = 4.dp).padding(top = 2.dp, bottom = SikemuxSpace.s3),
        ) {
            val full = room <= 0
            PickTile(PhoneIcons.Camera, "Camera", full) {
                leave {
                    val file = Picked.cameraFile(context)
                    shot = file.absolutePath
                    camera.launch(FileProvider.getUriForFile(context, context.packageName + ".fileprovider", file))
                }
            }
            PickTile(PhoneIcons.Image, "Photos", full) {
                leave {
                    photos.launch(PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly))
                }
            }
            PickTile(PhoneIcons.File, "Files", full) { leave { files.launch(arrayOf("*/*")) } }
        }
        Column(verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2)) {
            if (onPickFromStash != null) {
                SheetMenuItem(
                    label = "From stash",
                    onClick = {
                        onDismissRequest()
                        onPickFromStash()
                    },
                    leadingIcon = { StashMark() },
                )
            }
            if (onStashPrompt != null) {
                SheetMenuItem(
                    label = "Stash this prompt",
                    onClick = {
                        onDismissRequest()
                        onStashPrompt()
                    },
                    leadingIcon = { StashMark() },
                )
            }
        }
    }
}

@Composable
private fun StashMark() {
    Icon(PhoneIcons.Stash, contentDescription = null, modifier = Modifier.size(18.dp))
}

@Composable
private fun androidx.compose.foundation.layout.RowScope.PickTile(
    icon: ImageVector,
    label: String,
    full: Boolean,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxSpace.s3h)
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(6.dp),
        modifier =
            Modifier
                .weight(1f)
                .alpha(if (full) 0.4f else 1f)
                .clickable(enabled = !full, role = Role.Button, onClickLabel = label, onClick = onClick),
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier =
                Modifier
                    .fillMaxWidth()
                    .height(54.dp)
                    .clip(shape)
                    .background(palette.raised)
                    .border(1.dp, palette.border, shape),
        ) {
            Icon(icon, contentDescription = null, tint = palette.ink, modifier = Modifier.size(20.dp))
        }
        Text(label, style = SikemuxTheme.typography.ui(12.5f, FontWeight.Medium), color = palette.secondary)
    }
}

// Copies what the system screens hand over into the app's cache, so the next message can still read it later.
// Photos go as JPEG no larger than 2048 pixels on their longest side, which agents read at full detail.
internal object Picked {
    private const val LONGEST_EDGE = 2048
    private const val QUALITY = 85

    fun cameraFile(context: Context): File {
        val folder = File(context.cacheDir, "camera").apply { mkdirs() }
        return File(folder, "${UUID.randomUUID()}.jpg")
    }

    fun photo(
        context: Context,
        uri: Uri,
    ): Attachment {
        val stem = named(context, uri)?.substringBeforeLast('.')?.ifEmpty { null } ?: "photo"
        val source = ImageDecoder.createSource(context.contentResolver, uri)
        val image =
            ImageDecoder.decodeBitmap(source) { decoder, info, _ ->
                val size = info.size
                val scale = minOf(1f, LONGEST_EDGE.toFloat() / max(size.width, size.height))
                decoder.setTargetSize((size.width * scale).roundToInt(), (size.height * scale).roundToInt())
                decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
            }
        val file = target(context, "$stem.jpg")
        file.outputStream().use { out ->
            if (!image.compress(Bitmap.CompressFormat.JPEG, QUALITY, out)) throw IOException("could not read the photo")
        }
        image.recycle()
        return Attachment(
            id = UUID.randomUUID().toString(),
            kind = AttachmentKind.Image,
            name = "$stem.jpg",
            mime = "image/jpeg",
            uri = file.absolutePath,
            size = file.length(),
        )
    }

    fun file(
        context: Context,
        uri: Uri,
    ): Attachment {
        val resolver = context.contentResolver
        val name = named(context, uri) ?: "file"
        val extension = name.substringAfterLast('.', "").lowercase()
        val mime =
            resolver.getType(uri)
                ?: MimeTypeMap.getSingleton().getMimeTypeFromExtension(extension)
                ?: "application/octet-stream"
        val file = target(context, name)
        val input = resolver.openInputStream(uri) ?: throw IOException("could not open $name")
        input.use { from -> file.outputStream().use { from.copyTo(it) } }
        val image = mime.startsWith("image/") && mime != "image/svg+xml"
        return Attachment(
            id = UUID.randomUUID().toString(),
            kind = if (image) AttachmentKind.Image else AttachmentKind.File,
            name = name,
            mime = mime,
            uri = file.absolutePath,
            size = file.length(),
        )
    }

    private fun target(
        context: Context,
        name: String,
    ): File {
        val folder = File(context.cacheDir, "picked").apply { mkdirs() }
        return File(folder, "${UUID.randomUUID()}-${name.replace('/', '_')}")
    }

    private fun named(
        context: Context,
        uri: Uri,
    ): String? {
        if (uri.scheme == "file") return uri.lastPathSegment
        return context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { row ->
            if (row.moveToFirst()) row.getString(0)?.ifBlank { null } else null
        }
    }
}
