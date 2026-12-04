package com.nodelike.sikemux.chat.composer

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.core.LIMITS
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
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
    floating: Boolean = false,
    borderColor: Color? = null,
    content: @Composable ColumnScope.() -> Unit,
) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(if (floating) SikemuxRadius.card else SikemuxRadius.control)
    val edge =
        borderColor
            ?: when {
                focused -> palette.borderSelected
                floating -> palette.borderStrong
                else -> palette.border
            }
    val lift =
        if (floating) {
            Modifier.shadow(
                elevation = FLOATING_ELEVATION,
                shape = shape,
                ambientColor = Color.Black.copy(alpha = if (palette.isLight) 0.18f else 0.55f),
                spotColor = Color.Black.copy(alpha = if (palette.isLight) 0.24f else 0.72f),
            )
        } else {
            Modifier
        }
    Column(
        modifier =
            modifier
                .fillMaxWidth()
                .then(lift)
                .clip(shape)
                .background(palette.composer)
                .border(1.dp, edge, shape)
                .padding(SikemuxSpace.s2),
        content = content,
    )
}

@Composable
fun ReplyComposer(
    text: String,
    hint: String,
    canSend: Boolean,
    onText: (String) -> Unit,
    onSend: () -> Unit,
    modifier: Modifier = Modifier,
    attachments: List<Attachment> = emptyList(),
    onAttach: (List<Attachment>) -> Unit = {},
    onRemoveAttachment: (String) -> Unit = {},
    onProblem: (String) -> Unit = {},
    problem: String? = null,
    secret: Boolean = false,
    secretFooter: String? = null,
    busy: Boolean = false,
    enabled: Boolean = true,
    allowSendTapWhenDim: Boolean = false,
    floating: Boolean = false,
    maxLines: Int = REPLY_MAX_LINES,
) {
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    var attaching by remember { mutableStateOf(false) }
    val room = (LIMITS.MAX_ATTACHMENTS.toInt() - attachments.size).coerceAtLeast(0)
    val editable = enabled && !busy
    val tapSend: () -> Unit = {
        if (editable && (canSend || allowSendTapWhenDim)) onSend()
    }

    Column(
        modifier = modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
    ) {
        if (!problem.isNullOrBlank()) {
            ReplyProblemNotice(problem = problem, floating = floating)
        }
        ComposerCard(focused = focused, floating = floating) {
            if (!secret && attachments.isNotEmpty()) {
                ComposerAttachments(
                    attachments = attachments,
                    onRemove = onRemoveAttachment,
                    onRetry = tapSend,
                )
            }
            ReplyField(
                text = text,
                hint = hint,
                secret = secret,
                editable = editable,
                canSubmitSecret = canSend && editable,
                maxLines = maxLines,
                interaction = interaction,
                onText = onText,
                onSend = tapSend,
            )
            ReplyActionBar(
                secret = secret,
                secretFooter = secretFooter,
                canAdd = editable && room > 0,
                busy = busy,
                sendDim = !enabled || (!canSend && !busy),
                onOpenAttach = { attaching = true },
                onSend = tapSend,
            )
        }
    }

    if (!secret) {
        AttachSheet(
            shown = attaching,
            room = room,
            onDismissRequest = { attaching = false },
            onAttach = { picked ->
                val fitting = Uploads.fitting(attachments.size, picked)
                if (fitting.fits.isNotEmpty()) onAttach(fitting.fits)
                fitting.notice?.let(onProblem)
            },
            onProblem = onProblem,
        )
    }
}

@Composable
internal fun ReplyProblemNotice(
    problem: String,
    floating: Boolean,
) {
    val palette = SikemuxTheme.palette
    if (!floating) {
        Text(
            text = problem,
            style = SikemuxTheme.typography.meta,
            color = palette.danger,
            modifier = Modifier.padding(horizontal = SikemuxSpace.s1),
        )
        return
    }
    val shape = RoundedCornerShape(SikemuxRadius.control)
    Text(
        text = problem,
        style = SikemuxTheme.typography.meta,
        color = palette.danger,
        modifier =
            Modifier
                .fillMaxWidth()
                .shadow(
                    elevation = PILL_ELEVATION,
                    shape = shape,
                    ambientColor = Color.Black.copy(alpha = if (palette.isLight) 0.14f else 0.45f),
                    spotColor = Color.Black.copy(alpha = if (palette.isLight) 0.18f else 0.6f),
                ).clip(shape)
                .background(palette.overlay)
                .border(1.dp, palette.danger.copy(alpha = 0.5f), shape)
                .padding(horizontal = SikemuxSpace.s3, vertical = SikemuxSpace.s1h),
    )
}

@Composable
private fun ReplyField(
    text: String,
    hint: String,
    secret: Boolean,
    editable: Boolean,
    canSubmitSecret: Boolean,
    maxLines: Int,
    interaction: MutableInteractionSource,
    onText: (String) -> Unit,
    onSend: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val style = SikemuxTheme.typography.ui(14.5f).copy(lineHeight = 20.sp, color = palette.ink)
    Box(
        modifier =
            Modifier
                .fillMaxWidth()
                .heightIn(min = REPLY_FIELD_MIN_HEIGHT, max = REPLY_FIELD_MAX_HEIGHT)
                .padding(horizontal = SikemuxSpace.s2, vertical = 10.dp),
        contentAlignment = Alignment.TopStart,
    ) {
        if (text.isEmpty()) {
            Text(
                text = hint,
                style = style.copy(color = palette.inkFaint),
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        }
        if (secret) {
            ReplySecretField(text, style, editable, canSubmitSecret, onText, onSend, interaction)
        } else {
            BasicTextField(
                value = text,
                onValueChange = onText,
                enabled = editable,
                textStyle = style,
                cursorBrush = SolidColor(palette.accent),
                keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences),
                maxLines = maxLines,
                interactionSource = interaction,
                modifier = Modifier.fillMaxWidth(),
            )
        }
    }
}

@Composable
internal fun ReplyActionBar(
    secret: Boolean,
    secretFooter: String?,
    canAdd: Boolean,
    busy: Boolean,
    sendDim: Boolean,
    onOpenAttach: () -> Unit,
    onSend: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1),
        modifier = Modifier.fillMaxWidth().padding(top = SikemuxSpace.s1),
    ) {
        if (!secret) {
            IconActionButton(
                onClick = {
                    haptics.select()
                    onOpenAttach()
                },
                contentDescription = "Add photos or files",
                enabled = canAdd,
                tint = palette.inkDim,
                modifier = Modifier.size(width = 32.dp, height = 34.dp).alpha(if (canAdd) 1f else 0.4f),
            ) { BrandMark(PhoneIcons.Plus, size = 17.dp) }
        }
        if (secret && !secretFooter.isNullOrEmpty()) {
            Text(
                text = secretFooter,
                style = SikemuxTheme.typography.meta,
                color = palette.tertiary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f).padding(start = SikemuxSpace.s2),
            )
        } else {
            Spacer(Modifier.weight(1f))
        }
        SendCircle(busy = busy, dim = sendDim, onClick = onSend)
    }
}

@Composable
private fun ReplySecretField(
    text: String,
    style: TextStyle,
    enabled: Boolean,
    canSend: Boolean,
    onText: (String) -> Unit,
    onSend: () -> Unit,
    interaction: MutableInteractionSource,
) {
    val palette = SikemuxTheme.palette
    BasicTextField(
        value = text,
        onValueChange = onText,
        enabled = enabled,
        textStyle = style,
        cursorBrush = SolidColor(palette.accent),
        visualTransformation = PasswordVisualTransformation(),
        keyboardOptions =
            KeyboardOptions(
                autoCorrectEnabled = false,
                keyboardType = KeyboardType.Password,
                imeAction = ImeAction.Send,
            ),
        keyboardActions = KeyboardActions(onSend = { if (canSend) onSend() }),
        singleLine = true,
        interactionSource = interaction,
        modifier = Modifier.fillMaxWidth(),
    )
}

private const val REPLY_MAX_LINES = 6
private val REPLY_FIELD_MIN_HEIGHT = 48.dp
private val REPLY_FIELD_MAX_HEIGHT = 160.dp
private val FLOATING_ELEVATION = 16.dp
private val PILL_ELEVATION = 10.dp
