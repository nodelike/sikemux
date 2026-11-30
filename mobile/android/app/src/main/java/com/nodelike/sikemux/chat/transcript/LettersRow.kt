package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.AgentLetter
import com.nodelike.sikemux.core.ChatMessage
import com.nodelike.sikemux.core.PartTree
import com.nodelike.sikemux.core.ToolRow
import com.nodelike.sikemux.core.TriggerFired
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.mixedWith
import com.nodelike.sikemux.haptics.Haptics

@Composable
internal fun LettersMessageRow(
    message: ChatMessage,
    letters: List<AgentLetter>,
    strip: MessageStrip?,
    ctx: TranscriptRowContext,
    callbacks: MessageRowCallbacks,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val groups = remember(letters) { LetterGroup.of(letters) }
    val theirShape = RoundedCornerShape(topStart = 16.dp, topEnd = 16.dp, bottomStart = 6.dp, bottomEnd = 16.dp)
    val mineShape = RoundedCornerShape(topStart = 16.dp, topEnd = 16.dp, bottomStart = 16.dp, bottomEnd = 6.dp)
    val mineFill = palette.accent.mixedWith(palette.ink, 0.25f).mixedWith(palette.sunken, 0.1f)
    val mdCallbacks =
        remember(callbacks) {
            MarkdownCallbacks(callbacks.onOpenUrl, callbacks.onOpenAgent, callbacks.onOpenHostImage)
        }
    val crew = remember(ctx.crew, message.named) { ctx.crew.naming(message.named.orEmpty()) }

    Column(
        verticalArrangement = Arrangement.spacedBy(12.dp),
        modifier =
            Modifier
                .fillMaxWidth()
                .clickable {
                    Haptics.tabSwitch()
                    callbacks.onTapMessage(message)
                }
                .padding(top = 14.dp, bottom = 6.dp),
    ) {
        groups.forEach { group ->
            when (group) {
                is LetterGroup.Answers -> {
                    val first = group.answers.firstOrNull() ?: return@forEach
                    Column(verticalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.fillMaxWidth()) {
                        if (first.agentId != ctx.agentId) {
                            Text(
                                text = ChatWords.formatHandle(first.name),
                                style = typography.ui(12f),
                                color = palette.tertiary,
                            )
                        }
                        group.answers.forEach { ans ->
                            Box(
                                modifier =
                                    Modifier
                                        .fillMaxWidth(0.86f)
                                        .clip(theirShape)
                                        .background(palette.composer)
                                        .border(1.dp, palette.border.copy(alpha = 0.8f), theirShape)
                                        .padding(horizontal = 14.dp, vertical = 10.dp),
                            ) {
                                MarkdownRenderer(
                                    blocks = ans.questionTree?.blocks ?: plainBlocks(ans.question.orEmpty()),
                                    style = ProseStyle(sizeSp = 14f, lineHeightSp = 22f, color = palette.ink),
                                    crew = crew,
                                    callbacks = mdCallbacks,
                                )
                            }
                            Row(horizontalArrangement = Arrangement.End, modifier = Modifier.fillMaxWidth()) {
                                Box(
                                    modifier =
                                        Modifier
                                            .widthIn(max = 310.dp)
                                            .clip(mineShape)
                                            .background(mineFill)
                                            .padding(horizontal = 14.dp, vertical = 10.dp),
                                ) {
                                    Text(
                                        text = if (ans.secret == true) "Kept private" else ans.text,
                                        style = typography.ui(14f),
                                        color = if (ans.secret == true) palette.tertiary else palette.ink,
                                    )
                                }
                            }
                        }
                    }
                }
                is LetterGroup.Single -> {
                    val letter = group.letter
                    val trigger = letter.trigger
                    if (trigger != null) {
                        val foldKey = "${message.id}/letter/${group.at}/fired"
                        val open = ctx.isFoldOpen(foldKey, false)
                        FiredTriggerRow(
                            trigger = trigger,
                            atMs = message.sentAt,
                            open = open,
                            onToggle = { ctx.setFold(foldKey, !open) },
                        )
                    } else {
                        Column(
                            verticalArrangement = Arrangement.spacedBy(6.dp),
                            modifier = Modifier.fillMaxWidth(0.86f),
                        ) {
                            Row(
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                val sender = crew.agent(letter.agentId)
                                AgentMarkIcon(
                                    provider = letter.cli,
                                    chief = sender?.chief == true,
                                    sizeDp = 16f,
                                    face = sender?.face,
                                )
                                Text(
                                    text = ChatWords.formatHandle(letter.name),
                                    style = typography.ui(12.5f, FontWeight.SemiBold),
                                    color = palette.ink,
                                )
                                Spacer(modifier = Modifier.weight(1f))
                                message.sentAt?.let {
                                    Text(
                                        text = ChatWords.clock(it),
                                        style = typography.ui(11.5f),
                                        color = palette.inkFaint,
                                    )
                                }
                            }
                            Box(
                                modifier =
                                    Modifier
                                        .clip(theirShape)
                                        .background(palette.composer)
                                        .border(1.dp, palette.border.copy(alpha = 0.8f), theirShape)
                                        .padding(horizontal = 14.dp, vertical = 10.dp),
                            ) {
                                MarkdownRenderer(
                                    blocks = letter.tree?.blocks ?: plainBlocks(letter.text),
                                    style = ProseStyle(sizeSp = 14f, lineHeightSp = 22f, color = palette.ink),
                                    crew = crew,
                                    callbacks = mdCallbacks,
                                )
                            }
                        }
                    }
                }
            }
        }
        if (strip != null) {
            MessageActionStrip(
                strip = strip.copy(text = letters.joinToString("\n\n") { it.text }),
                mine = false,
            )
        }
    }
}

@Composable
private fun FiredTriggerRow(
    trigger: TriggerFired,
    atMs: Long?,
    open: Boolean,
    onToggle: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val shape = RoundedCornerShape(topStart = 16.dp, topEnd = 16.dp, bottomStart = 6.dp, bottomEnd = 16.dp)
    Column(verticalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.fillMaxWidth(0.86f)) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.clickable(onClick = onToggle),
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
                modifier = Modifier.weight(1f, fill = false),
            )
            atMs?.let { Text(text = ChatWords.clock(it), style = typography.ui(11.5f), color = palette.inkFaint) }
        }
        if (open) {
            Box(
                modifier =
                    Modifier
                        .clip(shape)
                        .background(palette.composer)
                        .border(1.dp, palette.border.copy(alpha = 0.8f), shape)
                        .padding(horizontal = 14.dp, vertical = 10.dp),
            ) {
                Text(text = trigger.prompt, style = typography.ui(14f), color = palette.ink)
            }
        }
    }
}

@Composable
internal fun SentInterAgentLine(
    row: ToolRow,
    sent: PartTree,
    provider: String,
    crew: TranscriptCrew,
    open: Boolean,
    onToggle: () -> Unit,
    mdCallbacks: MarkdownCallbacks,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val bubbleShape = RoundedCornerShape(topStart = 16.dp, topEnd = 16.dp, bottomStart = 6.dp, bottomEnd = 16.dp)
    Column(modifier = Modifier.fillMaxWidth().padding(top = 6.dp, bottom = 2.dp)) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
            modifier =
                Modifier.fillMaxWidth().height(28.dp).clickable {
                    Haptics.treeFold(!open)
                    onToggle()
                },
        ) {
            BrandMark(
                vector = PhoneIcons.Chevron,
                size = 10.dp,
                tint = palette.inkDim,
                modifier = Modifier.rotate(if (open) 90f else 0f),
            )
            Text(text = "Sent to", style = typography.ui(12.5f, FontWeight.SemiBold), color = palette.ink)
            val agents = row.agents
            if (!agents.isNullOrEmpty()) {
                AgentPillsRow(
                    row = row,
                    agents = agents,
                    provider = provider,
                    crew = crew,
                    onOpenAgent = mdCallbacks.onOpenAgent,
                )
            } else {
                Text(text = row.target, style = typography.ui(12.5f), color = palette.ink, maxLines = 1)
            }
            row.detail?.let { detail ->
                Text(
                    text = detail,
                    style = typography.ui(12.5f),
                    color = palette.inkDim,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
            }
        }
        if (open) {
            Box(
                modifier =
                    Modifier
                        .padding(top = 6.dp)
                        .fillMaxWidth(0.86f)
                        .clip(bubbleShape)
                        .background(palette.composer)
                        .border(1.dp, palette.border.copy(alpha = 0.8f), bubbleShape)
                        .padding(horizontal = 14.dp, vertical = 10.dp),
            ) {
                MarkdownRenderer(
                    blocks = sent.blocks,
                    style = ProseStyle(sizeSp = 14f, lineHeightSp = 22f, color = palette.ink),
                    crew = crew,
                    callbacks = mdCallbacks,
                )
            }
        }
    }
}

@Composable
internal fun MessageActionStrip(
    strip: MessageStrip,
    mine: Boolean,
    onEdit: (() -> Unit)? = null,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val context = LocalContext.current
    var copied by remember(strip.text) { mutableStateOf(false) }

    Row(
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().height(26.dp).padding(top = 6.dp),
    ) {
        if (mine) Spacer(modifier = Modifier.weight(1f))
        Box(
            contentAlignment = Alignment.Center,
            modifier =
                Modifier
                    .size(24.dp)
                    .clip(RoundedCornerShape(7.dp))
                    .clickable {
                        copyToClipboard(context, strip.text, label = "Message")
                        Haptics.copy()
                        copied = true
                    },
        ) {
            BrandMark(
                vector = if (copied) PhoneIcons.Check else PhoneIcons.Copy,
                size = 14.dp,
                tint = if (copied) palette.live else palette.inkFaint,
            )
        }
        if (onEdit != null) {
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier.size(24.dp).clip(RoundedCornerShape(7.dp)).clickable(onClick = onEdit),
            ) {
                BrandMark(vector = PhoneIcons.Pencil, size = 14.dp, tint = palette.inkFaint)
            }
        }
        strip.at?.let { at ->
            val label =
                strip.took?.let { "${ChatWords.sent(at)} · took ${ChatWords.duration(it.toDouble())}" }
                    ?: ChatWords.sent(at)
            Text(text = label, style = typography.ui(11f), color = palette.inkDim)
        }
        if (!mine && strip.rate != null) {
            Spacer(modifier = Modifier.weight(1f))
            Text(
                text = ChatWords.rate(strip.rate),
                style = typography.mono(11f).copy(fontStyle = FontStyle.Italic),
                color = palette.inkDim,
            )
        }
    }
}
