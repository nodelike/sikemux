package com.nodelike.sikemux.chat.composer

import android.content.Context
import android.net.Uri
import android.provider.OpenableColumns
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.content.MediaType
import androidx.compose.foundation.content.ReceiveContentListener
import androidx.compose.foundation.content.TransferableContent
import androidx.compose.foundation.content.consume
import androidx.compose.foundation.content.contentReceiver
import androidx.compose.foundation.content.hasMediaType
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.input.InputTransformation
import androidx.compose.foundation.text.input.OutputTransformation
import androidx.compose.foundation.text.input.TextFieldBuffer
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxTheme
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.File
import java.util.UUID

// Lets the screen around the composer focus it, read where the caret is, and let the keyboard go.
@Stable
class ComposerFocus {
    internal val requester = FocusRequester()
    internal var state: TextFieldState? = null
    internal var release: (() -> Unit)? = null

    // Where the caret is in the draft's words, for what is attached there.
    val caret: Int? get() = state?.selection?.min

    fun request() {
        try {
            requester.requestFocus()
        } catch (_: IllegalStateException) {
            // The field is not on screen yet.
        }
    }

    fun clear() {
        release?.invoke()
    }
}

private data class Pill(
    val start: Int,
    val end: Int,
    val shown: String,
)

private const val PILL_PAD = " "

private fun shownWords(
    token: TextToken,
    written: String,
): String =
    when {
        token.id.startsWith(Mentions.IMAGE) -> token.label ?: written
        token.id.startsWith(Mentions.TRACKED) -> token.label ?: written
        token.id.startsWith(Mentions.FILE) ||
            token.id.startsWith(Mentions.FOLDER) ||
            token.id.startsWith(Mentions.SKILL) -> written.drop(1).ifEmpty { written }
        else -> written
    }

private fun pillsOf(
    text: String,
    tokens: List<TextToken>,
): List<Pill> {
    var last = 0
    return tokens.sortedBy { it.start }.mapNotNull { token ->
        if (token.start < last || token.end > text.length || token.end <= token.start) return@mapNotNull null
        last = token.end
        Pill(token.start, token.end, PILL_PAD + shownWords(token, text.substring(token.start, token.end)) + PILL_PAD)
    }
}

// Where each pill lands in the words as shown, once the ones before it have changed length.
private fun shownRanges(pills: List<Pill>): List<IntRange> {
    var shift = 0
    return pills.map { pill ->
        val start = pill.start + shift
        shift += pill.shown.length - (pill.end - pill.start)
        start until start + pill.shown.length
    }
}

// Shows each chip in the draft by its words, such as `Image 1` for `[Image #1]`, so the caret steps over it whole.
// Held as one stable instance per draft so BasicTextField never rebuilds TransformedTextFieldState or restarts the IME
// on keystrokes; Compose's derivedStateOf tracks reads of draft.text and draft.tokens inside transformOutput().
internal class PillOutput(
    private val draft: ComposerDraft,
) : OutputTransformation {
    override fun TextFieldBuffer.transformOutput() {
        val tokens = draft.tokens
        if (tokens.isEmpty()) return
        val current = asCharSequence().toString()
        if (current != draft.text) return
        pillsOf(current, tokens).asReversed().forEach { replace(it.start, it.end, it.shown) }
    }

    override fun equals(other: Any?): Boolean = other is PillOutput && other.draft === draft

    override fun hashCode(): Int = System.identityHashCode(draft)
}

// Hands each edit the person makes to the draft, which may take a whole chip out when part of it was cut.
internal class DraftInput(
    private val draft: ComposerDraft,
) : InputTransformation {
    override fun TextFieldBuffer.transformInput() {
        val typed = asCharSequence().toString()
        val kept = draft.syncFromField(typed)
        if (kept == typed) return
        var same = 0
        while (same < kept.length && same < typed.length && kept[same] == typed[same]) same++
        replace(0, length, kept)
        selection = TextRange(same)
    }

    override fun equals(other: Any?): Boolean = other is DraftInput && other.draft === draft

    override fun hashCode(): Int = System.identityHashCode(draft)
}

private fun DrawScope.drawPills(
    layout: TextLayoutResult,
    ranges: List<IntRange>,
    fill: Color,
    scrolled: Float,
) {
    val radius = CornerRadius(SikemuxRadius.inlinePill.toPx())
    val inset = 1.dp.toPx()
    clipRect {
        translate(top = -scrolled) {
            for (range in ranges) {
                if (range.last >= layout.layoutInput.text.length) continue
                val first = layout.getLineForOffset(range.first)
                val lastLine = layout.getLineForOffset(range.last)
                for (line in first..lastLine) {
                    val from = maxOf(range.first, layout.getLineStart(line))
                    val to = minOf(range.last, layout.getLineEnd(line) - 1)
                    if (to < from) continue
                    val left = layout.getBoundingBox(from).left
                    val right = layout.getBoundingBox(to).right
                    val top = layout.getLineTop(line) + inset
                    val bottom = layout.getLineBottom(line) - inset
                    drawRoundRect(fill, Offset(left, top), Size(right - left, bottom - top), radius)
                }
            }
        }
    }
}

// The composer's field: the draft's words with its chips drawn as pills, and pictures the keyboard pastes taken in.
@OptIn(ExperimentalFoundationApi::class)
@Composable
fun ComposerInput(
    draft: ComposerDraft,
    focus: ComposerFocus,
    onPaste: (List<Attachment>) -> Unit,
    modifier: Modifier = Modifier,
    placeholder: String = "Message",
    editable: Boolean = true,
    focusOnShow: Boolean = false,
) {
    val palette = SikemuxTheme.palette
    val style = SikemuxTheme.typography.ui(14.5f).copy(lineHeight = 20.sp, color = palette.ink)
    val field = remember(draft) { TextFieldState(draft.text) }
    val scroll = rememberScrollState()
    val focusManager = LocalFocusManager.current
    val input = remember(draft) { DraftInput(draft) }
    val output = remember(draft) { PillOutput(draft) }
    var layout by remember { mutableStateOf<(() -> TextLayoutResult?)?>(null) }
    val rangesState = remember(draft) { derivedStateOf { shownRanges(pillsOf(draft.text, draft.tokens)) } }
    val empty by remember(field) { derivedStateOf { field.text.isEmpty() } }
    focus.state = field
    focus.release = { focusManager.clearFocus() }

    DisposableEffect(draft, field) {
        val sync: (String, Int?) -> Unit = { next, caret ->
            if (field.text.toString() != next) {
                field.edit {
                    replace(0, length, next)
                    selection = TextRange((caret ?: length).coerceIn(0, length))
                }
            }
        }
        sync(draft.text, draft.externalCaret)
        draft.onExternalEdit = sync
        onDispose {
            if (draft.onExternalEdit === sync) draft.onExternalEdit = null
        }
    }
    LaunchedEffect(focusOnShow) { if (focusOnShow) focus.request() }

    BasicTextField(
        state = field,
        modifier =
            modifier
                .fillMaxWidth()
                .heightIn(max = 160.dp)
                .focusRequester(focus.requester)
                .contentReceiver(rememberPasteReceiver(onPaste))
                .semantics { contentDescription = "Message" },
        enabled = editable,
        inputTransformation = input,
        textStyle = style,
        onTextLayout = { result -> layout = result },
        cursorBrush = SolidColor(palette.accent),
        outputTransformation = output,
        scrollState = scroll,
        decorator = { inner ->
            Box(Modifier.padding(horizontal = 8.dp, vertical = 12.dp)) {
                Box(
                    Modifier.matchParentSize().drawBehind {
                        val result = layout?.invoke() ?: return@drawBehind
                        val ranges = rangesState.value
                        if (ranges.isNotEmpty()) drawPills(result, ranges, palette.active, scroll.value.toFloat())
                    },
                )
                if (empty) {
                    Text(
                        text = placeholder,
                        style = style.copy(color = palette.inkFaint),
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                inner()
            }
        },
    )
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun rememberPasteReceiver(onPaste: (List<Attachment>) -> Unit): ReceiveContentListener {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val paste by rememberUpdatedState(onPaste)
    return remember(context, scope) {
        object : ReceiveContentListener {
            override fun onReceive(transferableContent: TransferableContent): TransferableContent? {
                if (!transferableContent.hasMediaType(MediaType.Image)) return transferableContent
                val uris = mutableListOf<Uri>()
                val rest =
                    transferableContent.consume { item ->
                        val uri = item.uri ?: return@consume false
                        uris.add(uri)
                        true
                    }
                if (uris.isNotEmpty()) {
                    scope.launch {
                        val picked = withContext(Dispatchers.IO) { uris.mapNotNull { copyPicked(context, it) } }
                        if (picked.isNotEmpty()) paste(picked)
                    }
                }
                return rest
            }
        }
    }
}

// A copy of what the keyboard pasted, kept in the app's cache since the keyboard's grant ends with the paste.
private fun copyPicked(
    context: Context,
    uri: Uri,
): Attachment? {
    val resolver = context.contentResolver
    val mime = resolver.getType(uri) ?: "image/png"
    val name = displayName(context, uri) ?: "image.${mime.substringAfter('/', "png")}"
    val folder = File(context.cacheDir, "picked").apply { mkdirs() }
    val file = File(folder, "${UUID.randomUUID()}-$name")
    return try {
        val copied =
            resolver.openInputStream(uri)?.use { source ->
                file.outputStream().use { source.copyTo(it) }
            }
        if (copied == null) return null
        Attachment(
            id = UUID.randomUUID().toString(),
            kind = AttachmentKind.Image,
            name = name,
            mime = mime,
            uri = file.absolutePath,
            size = file.length(),
        )
    } catch (cancelled: CancellationException) {
        throw cancelled
    } catch (_: Exception) {
        file.delete()
        null
    }
}

private fun displayName(
    context: Context,
    uri: Uri,
): String? =
    try {
        context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
            if (cursor.moveToFirst()) cursor.getString(0)?.substringAfterLast('/') else null
        }
    } catch (_: SecurityException) {
        null
    }
