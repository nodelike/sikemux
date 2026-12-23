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
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.AgentLetter
import com.nodelike.sikemux.core.ChatDetail
import com.nodelike.sikemux.core.normalized
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics

private val CARD_SHAPE = RoundedCornerShape(SikemuxRadius.row)
private val CHIP_SHAPE = RoundedCornerShape(8.dp)
private val SPINE_PILL_SHAPE = RoundedCornerShape(99.dp)

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun AnsweredAskCard(
    foldKey: String,
    answers: List<AgentLetter>,
    atMs: Long?,
    hasResumed: Boolean,
    crew: TranscriptCrew,
    ctx: TranscriptRowContext,
    mdCallbacks: MarkdownCallbacks,
    modifier: Modifier = Modifier,
) {
    if (answers.isEmpty()) return
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val defaultOpen = ctx.detail.normalized() == ChatDetail.FULL
    val open = ctx.isFoldOpen(foldKey, defaultOpen)
    val headline = remember(answers) { ChatDetailFolding.questionHeadline(answers) }
    val replyValues = remember(answers) { answers.map { it.text.trim() }.filter { it.isNotEmpty() } }
    val attachmentCount = remember(answers) { answers.sumOf { it.attachments.orEmpty().size } }
    val first = answers.first()
    val resumedHandle =
        remember(ctx.agentName, ctx.provider, ctx.chief) {
            ChatDetailFolding.resumedHandle(ctx.agentName, ctx.provider, ctx.chief)
        }

    Column(modifier = modifier.fillMaxWidth()) {
        Column(
            verticalArrangement = Arrangement.spacedBy(8.dp),
            modifier =
                Modifier
                    .fillMaxWidth()
                    .clip(CARD_SHAPE)
                    .background(palette.raised)
                    .border(1.dp, palette.border, CARD_SHAPE)
                    .padding(horizontal = 12.dp, vertical = 10.dp),
        ) {
            AnsweredAskHeader(
                headline = headline,
                senderName = first.name.takeIf { first.agentId != ctx.agentId },
                atMs = atMs,
            )
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp),
                modifier = Modifier.fillMaxWidth().padding(start = 26.dp),
            ) {
                replyValues.forEach { reply -> AnswerPill(text = reply) }
                if (attachmentCount > 0) {
                    AttachmentCountPill(count = attachmentCount)
                }
                Row(
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    modifier =
                        Modifier
                            .clip(CHIP_SHAPE)
                            .clickable(role = Role.Button) {
                                Haptics.treeFold(!open)
                                ctx.setFold(foldKey, !open)
                            }
                            .padding(horizontal = 4.dp, vertical = 3.dp),
                ) {
                    BrandMark(
                        vector = PhoneIcons.Chevron,
                        size = 10.dp,
                        tint = palette.inkDim,
                        modifier = Modifier.rotate(if (open) 90f else 0f),
                    )
                    Text(
                        text = if (open) "Hide question" else "Inspect question",
                        style = typography.ui(12f, FontWeight.Medium),
                        color = palette.inkDim,
                    )
                }
            }
            AnimatedVisibility(
                visible = open,
                enter = expandVertically(tween(150)) + fadeIn(tween(120)),
                exit = shrinkVertically(tween(120)) + fadeOut(tween(100)),
            ) {
                AnsweredAskDetails(answers = answers, crew = crew, mdCallbacks = mdCallbacks)
            }
        }
        if (hasResumed) {
            WakeupEmeraldSpine(resumedHandle = resumedHandle)
        }
    }
}

@Composable
private fun AnsweredAskHeader(
    headline: String?,
    senderName: String?,
    atMs: Long?,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth(),
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier =
                Modifier
                    .size(18.dp)
                    .clip(CircleShape)
                    .background(palette.live.copy(alpha = 0.14f))
                    .border(1.dp, palette.live.copy(alpha = 0.32f), CircleShape),
        ) {
            BrandMark(vector = PhoneIcons.Check, size = 10.dp, tint = palette.live)
        }
        Text(
            text = "Ask answered",
            style = typography.ui(12.5f, FontWeight.SemiBold),
            color = palette.live,
            maxLines = 1,
        )
        if (!senderName.isNullOrBlank()) {
            Text(
                text = ChatWords.formatHandle(senderName),
                style = typography.ui(12f),
                color = palette.tertiary,
                maxLines = 1,
            )
        }
        if (headline != null) {
            Text(text = "·", style = typography.ui(12f), color = palette.inkFaint)
            Text(
                text = headline,
                style = typography.ui(12.5f),
                color = palette.inkDim,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
        } else {
            Box(modifier = Modifier.weight(1f))
        }
        atMs?.let {
            Text(text = ChatWords.clock(it), style = typography.ui(11.5f), color = palette.inkFaint, maxLines = 1)
        }
    }
}

@Composable
private fun AnswerPill(text: String) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Box(
        modifier =
            Modifier
                .clip(CHIP_SHAPE)
                .background(palette.sunken)
                .border(1.dp, palette.live.copy(alpha = 0.30f), CHIP_SHAPE)
                .padding(horizontal = 8.dp, vertical = 3.dp),
    ) {
        Text(
            text = text,
            style = typography.ui(12.5f, FontWeight.Medium),
            color = palette.ink,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
private fun AttachmentCountPill(count: Int) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .clip(CHIP_SHAPE)
                .background(palette.sunken)
                .border(1.dp, palette.border, CHIP_SHAPE)
                .padding(horizontal = 7.dp, vertical = 3.dp),
    ) {
        BrandMark(vector = PhoneIcons.File, size = 11.dp, tint = palette.inkDim)
        Text(
            text = ChatDetailFolding.attachmentCountLabel(count),
            style = typography.ui(12f),
            color = palette.inkDim,
            maxLines = 1,
        )
    }
}

@Composable
private fun AnsweredAskDetails(
    answers: List<AgentLetter>,
    crew: TranscriptCrew,
    mdCallbacks: MarkdownCallbacks,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Column(verticalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth().padding(top = 4.dp)) {
        Hairline(color = palette.border)
        answers.forEach { ans ->
            Column(
                verticalArrangement = Arrangement.spacedBy(4.dp),
                modifier = Modifier.fillMaxWidth().padding(start = 26.dp),
            ) {
                if (ans.questionTree != null || !ans.question.isNullOrBlank()) {
                    MarkdownRenderer(
                        blocks = ans.questionTree?.blocks ?: plainBlocks(ans.question.orEmpty()),
                        style = ProseStyle(sizeSp = 13.5f, lineHeightSp = 20f, color = palette.secondary),
                        crew = crew,
                        callbacks = mdCallbacks,
                    )
                }
                val reply = ans.text.trim()
                if (reply.isNotEmpty()) {
                    Text(
                        text = reply,
                        style = typography.ui(13.5f, FontWeight.Medium),
                        color = palette.ink,
                    )
                }
                val files = ans.attachments.orEmpty()
                if (files.isNotEmpty()) {
                    files.forEach { file ->
                        val name = file.substringAfterLast('/').ifEmpty { file }
                        Row(
                            horizontalArrangement = Arrangement.spacedBy(5.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            BrandMark(vector = PhoneIcons.File, size = 11.dp, tint = palette.inkFaint)
                            Text(
                                text = name,
                                style = typography.mono(11.5f),
                                color = palette.inkDim,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun WakeupEmeraldSpine(resumedHandle: String) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.padding(start = 20.dp, top = 2.dp),
    ) {
        Box(
            modifier =
                Modifier
                    .width(1.5.dp)
                    .height(16.dp)
                    .clip(SPINE_PILL_SHAPE)
                    .background(palette.live.copy(alpha = 0.45f)),
        )
        Box(
            modifier =
                Modifier
                    .size(5.dp)
                    .clip(CircleShape)
                    .background(palette.live),
        )
        Text(
            text = "Resumed $resumedHandle",
            style = typography.ui(12f, FontWeight.Medium),
            color = palette.live,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}
