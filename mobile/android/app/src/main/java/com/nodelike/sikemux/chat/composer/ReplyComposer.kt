package com.nodelike.sikemux.chat.composer

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import uniffi.sikemux_mobile.ConnectionInterface
import java.io.File

data class AttachmentUploadResult(
    val paths: List<String>?,
    val attachments: List<Attachment>,
    val problem: String?,
)

suspend fun uploadAttachments(
    connection: ConnectionInterface,
    agentId: String,
    attachments: List<Attachment>,
    onUpdate: (List<Attachment>) -> Unit,
): AttachmentUploadResult {
    if (attachments.isEmpty()) return AttachmentUploadResult(emptyList(), emptyList(), null)
    var current = attachments
    val uploaded =
        Uploads.each(
            attachments = current,
            put = { file ->
                val bytes = withContext(Dispatchers.IO) { File(file.uri).readBytes() }
                connection.attachFile(agentId, file.name, file.mime, bytes)
            },
            mark = { id, change ->
                current = current.map { if (it.id == id) change(it) else it }
                onUpdate(current)
            },
        )
    val sent = uploaded.sent
    return if (sent != null) {
        AttachmentUploadResult(Uploads.paths(sent), sent, null)
    } else {
        AttachmentUploadResult(null, current, uploaded.problem ?: "Could not send every file to the host")
    }
}

@Composable
internal fun ComposerCard(
    focused: Boolean,
    modifier: Modifier = Modifier,
    borderColor: Color? = null,
    content: @Composable ColumnScope.() -> Unit,
) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxRadius.control)
    val edge = borderColor ?: if (focused) palette.borderSelected else palette.border
    Column(
        modifier =
            modifier
                .fillMaxWidth()
                .clip(shape)
                .background(palette.composer)
                .border(1.dp, edge, shape)
                .padding(SikemuxSpace.s2),
        content = content,
    )
}
