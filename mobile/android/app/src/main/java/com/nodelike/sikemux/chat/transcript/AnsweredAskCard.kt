package com.nodelike.sikemux.chat.transcript

import androidx.compose.animation.animateContentSize
import androidx.compose.animation.core.tween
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
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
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
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.core.AgentLetter
import com.nodelike.sikemux.core.ChatDetail
import com.nodelike.sikemux.core.MdElement
import com.nodelike.sikemux.core.normalized
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.InlinePill
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics

private val CARD_SHAPE = RoundedCornerShape(SikemuxRadius.row)
private val GUTTER = 16.dp
private val GUTTER_GAP = 8.dp
private const val FOLDED_ANSWER_LINES = 3
private val WHITESPACE = Regex("\\s+")

/** Questions an agent asked and what the person answered, said once on one quiet surface a tap opens in place. */
@Composable
internal fun AnsweredAskCard(
    foldKey: String,
    answers: List<AgentLetter>,
    atMs: Long?,
    crew: TranscriptCrew,
    ctx: TranscriptRowContext,
    mdCallbacks: MarkdownCallbacks,
    modifier: Modifier = Modifier,
) {
    if (answers.isEmpty()) return
    val palette = SikemuxTheme.palette
    val open = ctx.isFoldOpen(foldKey, ctx.detail.normalized() == ChatDetail.FULL)
    Column(
        verticalArrangement = Arrangement.spacedBy(12.dp),
        modifier =
            modifier
                .fillMaxWidth()
                .clip(CARD_SHAPE)
                .background(palette.raised)
                .border(1.dp, palette.border, CARD_SHAPE)
                .clickable(onClickLabel = if (open) "Hide question" else "Show question", role = Role.Button) {
                    Haptics.treeFold(!open)
                    ctx.setFold(foldKey, !open)
                }
                .animateContentSize(tween(150))
                .padding(horizontal = 14.dp, vertical = 11.dp),
    ) {
        answers.forEachIndexed { index, letter ->
            val blocks =
                remember(letter.questionTree, letter.question) {
                    letter.questionTree?.blocks ?: plainBlocks(letter.question.orEmpty())
                }
            Column(verticalArrangement = Arrangement.spacedBy(4.dp), modifier = Modifier.fillMaxWidth()) {
                if (index == 0) {
                    QuestionHead(letter = letter, blocks = blocks, open = open, crew = crew, ctx = ctx) {
                        FoldEnd(open = open, atMs = atMs)
                    }
                    if (open && blocks.isNotEmpty()) {
                        WholeQuestion(blocks, crew, mdCallbacks, Modifier.padding(start = GUTTER + GUTTER_GAP))
                    }
                } else if (open) {
                    Row(horizontalArrangement = Arrangement.spacedBy(GUTTER_GAP)) {
                        AskerMark(letter, crew, ctx, Modifier.padding(top = 3.dp))
                        WholeQuestion(blocks, crew, mdCallbacks, Modifier.weight(1f))
                    }
                } else {
                    QuestionHead(letter = letter, blocks = blocks, open = false, crew = crew, ctx = ctx)
                }
                AnswerRow(letter = letter, open = open, mdCallbacks = mdCallbacks)
            }
        }
    }
}

/** The question as one line of plain words, giving way to the asker's name once the whole question shows below. */
@Composable
private fun QuestionHead(
    letter: AgentLetter,
    blocks: List<MdElement>,
    open: Boolean,
    crew: TranscriptCrew,
    ctx: TranscriptRowContext,
    end: @Composable () -> Unit = {},
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val line = remember(blocks) { FindText.shown(blocks).replace(WHITESPACE, " ").trim() }
    val named = open || line.isEmpty()
    Row(
        horizontalArrangement = Arrangement.spacedBy(GUTTER_GAP),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth(),
    ) {
        AskerMark(letter, crew, ctx)
        Text(
            text = if (named) ChatWords.formatHandle(letter.name) else line,
            style = typography.ui(if (named) 12f else 13f).copy(lineHeight = 18.sp),
            color = if (named) palette.tertiary else palette.secondary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        end()
    }
}

@Composable
private fun FoldEnd(
    open: Boolean,
    atMs: Long?,
) {
    val palette = SikemuxTheme.palette
    atMs?.let {
        Text(
            text = ChatWords.clock(it),
            style = SikemuxTheme.typography.ui(11.5f),
            color = palette.tertiary,
            maxLines = 1,
        )
    }
    BrandMark(
        vector = PhoneIcons.Chevron,
        size = 10.dp,
        tint = palette.tertiary,
        modifier = Modifier.rotate(if (open) 90f else 0f),
    )
}

@Composable
private fun AskerMark(
    letter: AgentLetter,
    crew: TranscriptCrew,
    ctx: TranscriptRowContext,
    modifier: Modifier = Modifier,
) {
    val known = crew.agent(letter.agentId)
    val own = letter.agentId == ctx.agentId
    AgentMarkIcon(
        provider = letter.cli.ifBlank { known?.provider ?: if (own) ctx.provider else "" },
        chief = known?.chief ?: (own && ctx.chief),
        sizeDp = GUTTER.value,
        modifier = modifier,
        face = known?.face ?: ctx.face.takeIf { own },
        agentId = letter.agentId,
        name = letter.name,
    )
}

@Composable
private fun WholeQuestion(
    blocks: List<MdElement>,
    crew: TranscriptCrew,
    mdCallbacks: MarkdownCallbacks,
    modifier: Modifier,
) {
    Box(modifier = modifier.padding(bottom = 6.dp)) {
        MarkdownRenderer(
            blocks = blocks,
            style = ProseStyle(sizeSp = 14f, lineHeightSp = 22f, color = SikemuxTheme.palette.ink),
            crew = crew,
            callbacks = mdCallbacks,
        )
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun AnswerRow(
    letter: AgentLetter,
    open: Boolean,
    mdCallbacks: MarkdownCallbacks,
) {
    val palette = SikemuxTheme.palette
    val reply = letter.text.trim()
    val files = letter.attachments.orEmpty()
    if (reply.isEmpty() && files.isEmpty()) return
    Row(horizontalArrangement = Arrangement.spacedBy(GUTTER_GAP), modifier = Modifier.fillMaxWidth()) {
        Box(contentAlignment = Alignment.Center, modifier = Modifier.width(GUTTER).padding(top = 4.dp)) {
            BrandMark(vector = PhoneIcons.Check, size = 12.dp, tint = palette.live)
        }
        Column(verticalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.weight(1f)) {
            if (reply.isNotEmpty()) {
                Text(
                    text = reply,
                    style = SikemuxTheme.typography.ui(14f, FontWeight.Medium).copy(lineHeight = 20.sp),
                    color = palette.ink,
                    maxLines = if (open) Int.MAX_VALUE else FOLDED_ANSWER_LINES,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            if (files.isNotEmpty()) {
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                    itemVerticalAlignment = Alignment.Bottom,
                ) {
                    files.forEach { path -> SentFile(path, mdCallbacks) }
                }
            }
        }
    }
}

@Composable
private fun SentFile(
    path: String,
    mdCallbacks: MarkdownCallbacks,
) {
    val picture = HostFileRules.imagePath(path)
    val pictures = mdCallbacks.pictures
    if (picture != null && pictures != null) {
        SentPicture(path = picture, pictures = pictures, callbacks = mdCallbacks)
        return
    }
    val tertiary = SikemuxTheme.palette.tertiary
    InlinePill(
        label = path.substringAfterLast('/'),
        textSizeSp = 12f,
        onClick = picture?.let { { mdCallbacks.onOpenHostImage(it) } },
        mark = {
            BrandMark(
                vector = if (picture != null) PhoneIcons.Image else PhoneIcons.File,
                size = 12.dp,
                tint = tertiary,
            )
        },
    )
}
