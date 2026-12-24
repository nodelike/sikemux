package com.nodelike.sikemux.chat.transcript

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.ChatDetail
import com.nodelike.sikemux.core.FiredRequest
import com.nodelike.sikemux.core.PartTree
import com.nodelike.sikemux.core.TriggerFired
import com.nodelike.sikemux.core.normalized
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import java.util.Locale

private val CARD_INDENT = 24.dp
private val CARD_SHAPE = RoundedCornerShape(SikemuxRadius.row)
private val PAYLOAD_SHAPE = RoundedCornerShape(8.dp)
private const val SUMMARY_SEPARATOR = " · "
private const val KIBIBYTE = 1024

@Composable
internal fun FiredTriggerRow(
    keyPrefix: String,
    trigger: TriggerFired,
    tree: PartTree?,
    atMs: Long?,
    crew: TranscriptCrew,
    ctx: TranscriptRowContext,
    mdCallbacks: MarkdownCallbacks,
) {
    val request = trigger.request
    if (request != null) {
        WebhookEventCard(
            keyPrefix = keyPrefix,
            trigger = trigger,
            request = request,
            tree = tree,
            atMs = atMs,
            crew = crew,
            ctx = ctx,
            mdCallbacks = mdCallbacks,
        )
    } else {
        ScheduledTriggerRow(
            keyPrefix = keyPrefix,
            trigger = trigger,
            tree = tree,
            atMs = atMs,
            crew = crew,
            ctx = ctx,
            mdCallbacks = mdCallbacks,
        )
    }
}

@Composable
private fun ScheduledTriggerRow(
    keyPrefix: String,
    trigger: TriggerFired,
    tree: PartTree?,
    atMs: Long?,
    crew: TranscriptCrew,
    ctx: TranscriptRowContext,
    mdCallbacks: MarkdownCallbacks,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val foldKey = "$keyPrefix/fired"
    val open = ctx.isFoldOpen(foldKey, ctx.detail.normalized() == ChatDetail.FULL)
    Column(modifier = Modifier.fillMaxWidth()) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
            modifier =
                Modifier
                    .fillMaxWidth()
                    .heightIn(min = 24.dp)
                    .clickable(role = Role.Button) {
                        Haptics.treeFold(!open)
                        ctx.setFold(foldKey, !open)
                    }
                    .semantics {
                        contentDescription = trigger.title
                        stateDescription = if (open) "expanded" else "collapsed"
                    },
        ) {
            BrandMark(
                vector = PhoneIcons.Chevron,
                size = 10.dp,
                tint = palette.inkFaint,
                modifier = Modifier.rotate(if (open) 90f else 0f),
            )
            BrandMark(vector = PhoneIcons.Timer, size = 13.dp, tint = palette.cmd)
            Text(
                text = trigger.title,
                style = typography.ui(12.5f, FontWeight.SemiBold),
                color = palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            atMs?.let { Text(text = ChatWords.clock(it), style = typography.ui(11.5f), color = palette.inkFaint) }
        }
        AnimatedVisibility(
            visible = open,
            enter = expandVertically(tween(150)) + fadeIn(tween(120)),
            exit = shrinkVertically(tween(120)) + fadeOut(tween(100)),
        ) {
            LetterFrame(modifier = Modifier.padding(top = 4.dp)) {
                MarkdownRenderer(
                    blocks = tree?.blocks ?: plainBlocks(trigger.prompt),
                    style = ProseStyle(sizeSp = 14f, lineHeightSp = 22f, color = palette.ink),
                    crew = crew,
                    callbacks = mdCallbacks,
                )
            }
        }
    }
}

@Composable
private fun WebhookEventCard(
    keyPrefix: String,
    trigger: TriggerFired,
    request: FiredRequest,
    tree: PartTree?,
    atMs: Long?,
    crew: TranscriptCrew,
    ctx: TranscriptRowContext,
    mdCallbacks: MarkdownCallbacks,
) {
    val palette = SikemuxTheme.palette
    val trimmedPrompt = trigger.prompt.trim()
    val hasPrompt = trimmedPrompt.isNotEmpty() && trimmedPrompt != trigger.title.trim()
    val promptKey = "$keyPrefix/prompt"
    val payloadKey = "$keyPrefix/request"
    val promptOpen = hasPrompt && ctx.isFoldOpen(promptKey, false)
    val payloadOpen = ctx.isFoldOpen(payloadKey, false)

    Column(
        verticalArrangement = Arrangement.spacedBy(4.dp),
        modifier =
            Modifier
                .fillMaxWidth()
                .clip(CARD_SHAPE)
                .background(palette.raised)
                .border(1.dp, palette.border, CARD_SHAPE)
                .padding(start = 13.dp, end = 13.dp, top = 11.dp, bottom = 8.dp),
    ) {
        WebhookCardHeader(trigger = trigger, sender = request.sender, atMs = atMs)
        request.summary?.takeIf { it.isNotEmpty() }?.let { summary ->
            WebhookCardSummary(summary = summary)
        }
        Row(
            horizontalArrangement = Arrangement.spacedBy(18.dp),
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.fillMaxWidth().padding(start = CARD_INDENT),
        ) {
            if (hasPrompt) {
                WebhookCardFold(
                    label = "Prompt",
                    open = promptOpen,
                    onToggle = {
                        Haptics.treeFold(!promptOpen)
                        ctx.setFold(promptKey, !promptOpen)
                    },
                )
            }
            WebhookCardFold(
                label = "Payload · ${payloadSize(request.body)}",
                open = payloadOpen,
                onToggle = {
                    Haptics.treeFold(!payloadOpen)
                    ctx.setFold(payloadKey, !payloadOpen)
                },
            )
        }
        AnimatedVisibility(
            visible = promptOpen,
            enter = expandVertically(tween(150)) + fadeIn(tween(120)),
            exit = shrinkVertically(tween(120)) + fadeOut(tween(100)),
        ) {
            Column(modifier = Modifier.fillMaxWidth().padding(start = CARD_INDENT, top = 4.dp)) {
                MarkdownRenderer(
                    blocks = tree?.blocks ?: plainBlocks(trigger.prompt),
                    style = ProseStyle(sizeSp = 14f, lineHeightSp = 22f, color = palette.ink),
                    crew = crew,
                    callbacks = mdCallbacks,
                )
            }
        }
        AnimatedVisibility(
            visible = payloadOpen,
            enter = expandVertically(tween(150)) + fadeIn(tween(120)),
            exit = shrinkVertically(tween(120)) + fadeOut(tween(100)),
        ) {
            WebhookPayloadBox(
                request = request,
                crew = crew,
                mdCallbacks = mdCallbacks,
                modifier = Modifier.padding(start = CARD_INDENT, top = 4.dp),
            )
        }
    }
}

@Composable
private fun WebhookCardHeader(
    trigger: TriggerFired,
    sender: String?,
    atMs: Long?,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val mark = if (sender == "github") PhoneIcons.Github else PhoneIcons.Bolt
    Row(
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth(),
    ) {
        BrandMark(vector = mark, size = 16.dp, tint = palette.ink)
        Text(
            text = trigger.title,
            style = typography.ui(13f, FontWeight.SemiBold),
            color = palette.ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        atMs?.let {
            Text(
                text = ChatWords.clock(it),
                style = typography.ui(11.5f),
                color = palette.inkFaint,
            )
        }
    }
}

@Composable
private fun WebhookCardSummary(summary: String) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val sepIndex = summary.indexOf(SUMMARY_SEPARATOR)
    val styled =
        buildAnnotatedString {
            if (sepIndex >= 0) {
                withStyle(SpanStyle(color = palette.secondary)) {
                    append(summary.substring(0, sepIndex))
                }
                withStyle(SpanStyle(color = palette.inkFaint)) {
                    append(summary.substring(sepIndex))
                }
            } else {
                withStyle(SpanStyle(color = palette.secondary)) {
                    append(summary)
                }
            }
        }
    Text(
        text = styled,
        style = typography.mono(11.5f),
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
        modifier = Modifier.fillMaxWidth().padding(start = CARD_INDENT),
    )
}

@Composable
private fun WebhookCardFold(
    label: String,
    open: Boolean,
    onToggle: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .heightIn(min = 24.dp)
                .clickable(role = Role.Button, onClick = onToggle)
                .semantics {
                    contentDescription = label
                    stateDescription = if (open) "expanded" else "collapsed"
                },
    ) {
        BrandMark(
            vector = PhoneIcons.Chevron,
            size = 10.dp,
            tint = palette.secondary,
            modifier = Modifier.rotate(if (open) 90f else 0f),
        )
        Text(
            text = label,
            style = typography.ui(12.5f),
            color = palette.secondary,
            maxLines = 1,
        )
    }
}

@Composable
private fun WebhookPayloadBox(
    request: FiredRequest,
    crew: TranscriptCrew,
    mdCallbacks: MarkdownCallbacks,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Column(
        verticalArrangement = Arrangement.spacedBy(8.dp),
        modifier =
            modifier
                .fillMaxWidth()
                .clip(PAYLOAD_SHAPE)
                .background(palette.sunken)
                .border(1.dp, palette.border, PAYLOAD_SHAPE)
                .padding(10.dp),
    ) {
        if (request.headers.isNotEmpty()) {
            Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                request.headers.forEach { header ->
                    Text(
                        text =
                            buildAnnotatedString {
                                withStyle(SpanStyle(color = palette.inkFaint)) { append(header.name) }
                                append(' ')
                                withStyle(SpanStyle(color = palette.ink)) { append(header.value) }
                            },
                        style = typography.mono(11f),
                    )
                }
            }
        }
        val bodyTree = request.bodyTree
        if (bodyTree != null) {
            MarkdownRenderer(
                blocks = bodyTree.blocks,
                style = ProseStyle.prose(palette),
                crew = crew,
                callbacks = mdCallbacks,
            )
        } else if (request.body.isNotEmpty()) {
            Text(
                text = request.body,
                style = typography.mono(11.5f),
                color = palette.ink,
            )
        }
    }
}

private fun payloadSize(body: String): String {
    val bytes = body.toByteArray(Charsets.UTF_8).size
    return if (bytes < KIBIBYTE) {
        "$bytes B"
    } else {
        String.format(Locale.US, "%.1f KB", bytes / KIBIBYTE.toDouble())
    }
}
