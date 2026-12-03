package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.InlineTextContent
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.core.ChatMessage
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.ImageDecoders
import com.nodelike.sikemux.core.SentChip
import com.nodelike.sikemux.core.SentChipKind
import com.nodelike.sikemux.core.SentSpan
import com.nodelike.sikemux.design.AgentInlinePill
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.ImageInlinePill
import com.nodelike.sikemux.design.InlinePill
import com.nodelike.sikemux.design.InlinePillSizer
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxPalette
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.appendInline
import com.nodelike.sikemux.design.currentInlinePillSizer
import com.nodelike.sikemux.design.mixedWith
import com.nodelike.sikemux.haptics.Haptics

@Composable
internal fun UserMessageRow(
    message: ChatMessage,
    look: RowLook,
    ctx: TranscriptRowContext,
    callbacks: MessageRowCallbacks,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val failed = look.unsent?.failed == true
    val sending = look.unsent?.sending == true
    val typed = remember(message.parts) { message.parts.filterIsInstance<ChatPart.Text>() }
    val rawText = remember(typed) { typed.joinToString("\n\n") { it.text } }
    val spans = message.spans.orEmpty()
    val imagePaths =
        remember(spans) {
            spans.mapNotNull { span ->
                span.chip?.takeIf { it.kind == SentChipKind.IMAGE }?.carried?.takeIf { it.isNotEmpty() }
            }
        }
    val thumbs = remember(message.id) { mutableStateMapOf<String, ImageBitmap>() }
    LaunchedEffect(imagePaths, ctx.core) {
        val core = ctx.core ?: return@LaunchedEffect
        val cache = ctx.fileCache ?: return@LaunchedEffect
        for (path in imagePaths) {
            if (path !in thumbs) {
                cache.read(core, path)?.let { file ->
                    ImageDecoders.decodeFile(file, maxDimensionPx = 96)?.let { thumbs[path] = it }
                }
            }
        }
    }
    val extraContext =
        remember(message.context, spans) {
            message.context.orEmpty().filter { item -> spans.none { it.chip?.carried == item.uri } }
        }
    val attachments = message.attachments.orEmpty()
    val bubbleFill = palette.accent.mixedWith(palette.ink, 0.25f).mixedWith(palette.sunken, 0.1f)
    val bubbleShape = RoundedCornerShape(topStart = 16.dp, topEnd = 16.dp, bottomStart = 16.dp, bottomEnd = 6.dp)

    Column(
        horizontalAlignment = Alignment.End,
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(top = if (look.followsOwn) 4.dp else 20.dp, bottom = if (look.followedByOwn) 0.dp else 10.dp),
    ) {
        if (attachments.isNotEmpty()) {
            SentAttachmentsRow(paths = attachments, onOpenHostImage = callbacks.onOpenHostImage)
        }
        if (extraContext.isNotEmpty()) {
            SentContextRow(items = extraContext)
        }
        if (look.editing) {
            MessageEditorBox(
                rowId = message.id,
                initialText = rawText,
                bubbleFill = bubbleFill,
                bubbleShape = bubbleShape,
                onCancel = callbacks.onCancelEdit,
                onSend = { callbacks.onSendEdit(message.id, it) },
            )
        } else if (rawText.isNotEmpty() || (attachments.isEmpty() && extraContext.isEmpty())) {
            val pillSizer = currentInlinePillSizer()
            val built =
                remember(rawText, spans, typed, ctx.finding, ctx.crew, thumbs.size, palette, pillSizer) {
                    buildSentText(rawText, spans, typed, ctx.finding, ctx.crew, thumbs, palette, callbacks, pillSizer)
                }
            Box(
                modifier =
                    Modifier
                        .widthIn(max = 310.dp)
                        .alpha(if (sending) 0.7f else 1f)
                        .clip(bubbleShape)
                        .background(bubbleFill)
                        .then(if (failed) Modifier.border(1.dp, palette.danger, bubbleShape) else Modifier)
                        .clickable {
                            Haptics.tabSwitch()
                            callbacks.onTapMessage(message)
                        }
                        .padding(horizontal = 14.dp, vertical = 10.dp),
            ) {
                Text(
                    text = built.first,
                    inlineContent = built.second,
                    style = typography.ui(14f).copy(lineHeight = 22.sp),
                    color = palette.ink,
                )
            }
        }
        UserMessageMetaLine(message = message, look = look, failed = failed, sending = sending, callbacks = callbacks)
    }
}

@Composable
private fun UserMessageMetaLine(
    message: ChatMessage,
    look: RowLook,
    failed: Boolean,
    sending: Boolean,
    callbacks: MessageRowCallbacks,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    when {
        failed ->
            Row(
                horizontalArrangement = Arrangement.spacedBy(5.dp),
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.clickable { callbacks.onRetryUnsent(message.id) }.padding(top = 5.dp),
            ) {
                BrandMark(vector = PhoneIcons.Warning, size = 12.dp, tint = palette.danger)
                Text(text = "Not sent", style = typography.ui(12f, FontWeight.Medium), color = palette.danger)
                Text(text = "·", style = typography.ui(12f), color = palette.inkFaint)
                Text(text = "Retry", style = typography.ui(12f, FontWeight.Medium), color = palette.ink)
            }
        sending ->
            Text(
                text = "Sending…",
                style = typography.ui(11f),
                color = palette.inkFaint,
                modifier = Modifier.padding(top = 4.dp),
            )
        look.strip != null && !look.editing ->
            MessageActionStrip(
                strip = look.strip,
                mine = true,
                onEdit = if (look.editable) ({ callbacks.onStartEdit(message) }) else null,
            )
        !look.followedByOwn && !look.editing && message.sentAt != null ->
            Text(
                text = ChatWords.clock(message.sentAt),
                style = typography.ui(11f),
                color = palette.inkFaint,
                modifier = Modifier.padding(top = 4.dp),
            )
    }
}

private val imageNumberRegex = Regex("""\d+""")

internal fun buildSentText(
    text: String,
    spans: List<SentSpan>,
    typed: List<ChatPart.Text>,
    finding: Finding?,
    crew: TranscriptCrew,
    thumbs: Map<String, ImageBitmap>,
    palette: SikemuxPalette,
    callbacks: MessageRowCallbacks,
    pillSizer: InlinePillSizer = InlinePillSizer.Fallback,
): Pair<AnnotatedString, Map<String, InlineTextContent>> {
    if (finding != null) return buildHighlightedSentText(typed, finding, palette) to emptyMap()
    if (spans.isEmpty()) return AnnotatedString(text) to emptyMap()
    val inlines = LinkedHashMap<String, InlineTextContent>()
    var seq = 0
    val annotated =
        buildAnnotatedString {
            for (span in spans) {
                val chip = span.chip
                if (chip == null || chip.kind == SentChipKind.OTHER) {
                    append(span.text)
                    continue
                }
                val (key, title) = PillWords.words(chip.kind, chip.label)
                val id = "sent_${seq++}"
                val placeholder = sentChipPlaceholder(chip, key, title, crew, pillSizer)
                inlines[id] =
                    InlineTextContent(placeholder) {
                        SentChipPill(chip, key, title, crew, thumbs, palette, callbacks)
                    }
                appendInline(id, key)
            }
        }
    return annotated to inlines
}

private fun sentChipPlaceholder(
    chip: SentChip,
    key: String,
    title: String?,
    crew: TranscriptCrew,
    pillSizer: InlinePillSizer,
) = when (chip.kind) {
    SentChipKind.IMAGE -> {
        val num = imageNumberRegex.find(chip.label)?.value?.toIntOrNull()
        if (num != null) {
            pillSizer.imagePlaceholder(num)
        } else {
            pillSizer.placeholder(label = key, textSizeSp = 12.5f, hasMark = true)
        }
    }
    SentChipKind.AGENT -> {
        val known = crew.agent(PillWords.agentId(chip.carried))
        pillSizer.agentPlaceholder(known?.written ?: ChatWords.formatHandle(key))
    }
    else -> pillSizer.placeholder(label = key, title = title, textSizeSp = 12.5f, hasMark = true)
}

private fun buildHighlightedSentText(
    typed: List<ChatPart.Text>,
    finding: Finding,
    palette: SikemuxPalette,
): AnnotatedString =
    buildAnnotatedString {
        typed.forEachIndexed { idx, part ->
            if (idx > 0) append("\n\n")
            val base = length
            append(part.text)
            for ((range, isCurrent) in finding.typedRanges(part)) {
                addStyle(
                    SpanStyle(
                        background = if (isCurrent) palette.accent else palette.accent.copy(alpha = 0.34f),
                        color = if (isCurrent) palette.sunken else palette.ink,
                    ),
                    base + range.start,
                    base + range.end,
                )
            }
        }
    }

@Composable
private fun SentChipPill(
    chip: SentChip,
    key: String,
    title: String?,
    crew: TranscriptCrew,
    thumbs: Map<String, ImageBitmap>,
    palette: SikemuxPalette,
    callbacks: MessageRowCallbacks,
) {
    when (chip.kind) {
        SentChipKind.IMAGE -> {
            val path = chip.carried
            val thumb = path?.let { thumbs[it] }
            val num = imageNumberRegex.find(chip.label)?.value?.toIntOrNull()
            if (num != null) {
                ImageInlinePill(
                    index = num,
                    onClick = path?.let { p -> { callbacks.onOpenHostImage(p) } },
                    thumbnail = {
                        if (thumb != null) {
                            Image(
                                bitmap = thumb,
                                contentDescription = null,
                                contentScale = ContentScale.Crop,
                                modifier = Modifier.size(14.dp).clip(RoundedCornerShape(3.dp)),
                            )
                        } else {
                            BrandMark(vector = PhoneIcons.Image, size = 12.dp, tint = palette.tertiary)
                        }
                    },
                )
            } else {
                InlinePill(
                    label = key,
                    textSizeSp = 12.5f,
                    onClick = path?.let { p -> { callbacks.onOpenHostImage(p) } },
                    mark = { BrandMark(vector = PhoneIcons.Image, size = 12.dp, tint = palette.tertiary) },
                )
            }
        }
        SentChipKind.AGENT -> SentAgentChipPill(chip, key, crew, palette, callbacks)
        else -> {
            val icon = PhoneIcons.named(PillWords.iconName(chip.kind)) ?: PhoneIcons.File
            InlinePill(
                label = key,
                title = title,
                textSizeSp = 12.5f,
                mark = { BrandMark(vector = icon, size = 12.dp, tint = palette.tertiary) },
            )
        }
    }
}

@Composable
private fun SentAgentChipPill(
    chip: SentChip,
    key: String,
    crew: TranscriptCrew,
    palette: SikemuxPalette,
    callbacks: MessageRowCallbacks,
) {
    val agentId = PillWords.agentId(chip.carried)
    val known = crew.agent(agentId)
    val handle = known?.written ?: ChatWords.formatHandle(key)
    AgentInlinePill(
        agentName = handle,
        onClick = agentId?.let { target -> { callbacks.onOpenAgent(target) } },
        mark = {
            val isChief = known?.chief == true || handle == "@Chief"
            val icon =
                if (isChief) {
                    PhoneIcons.Brand
                } else {
                    known?.provider?.let(PhoneIcons::agentMark) ?: PhoneIcons.Agent
                }
            val tint =
                when {
                    isChief -> palette.accent
                    PhoneIcons.isMulticolor(icon.name) -> null
                    else -> palette.tertiary
                }
            BrandMark(vector = icon, size = 12.dp, tint = tint)
        },
    )
}
