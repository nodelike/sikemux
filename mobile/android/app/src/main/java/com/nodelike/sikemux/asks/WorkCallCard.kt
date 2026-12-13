package com.nodelike.sikemux.asks

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.core.CallWork
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.core.formatAgeShort
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics

@Composable
internal fun WorkCallCardBody(
    core: String,
    call: PersonCall,
    crew: AskCrew,
    nowMs: Long,
    canSnooze: Boolean,
    hostFiles: HostFiles?,
    onSnooze: () -> Unit,
    onOpenArtifact: (pageId: String, title: String) -> Unit,
    onOpenLink: (String) -> Unit,
    onOpenAgent: (String) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val senderName = remember(call) { WorkCallRules.senderName(call) }
    val firstName = remember(call) { WorkCallRules.firstName(call) }

    Column(verticalArrangement = Arrangement.spacedBy(12.dp), modifier = Modifier.fillMaxWidth()) {
        WorkSenderCard(
            call = call,
            senderName = senderName,
            nowMs = nowMs,
            canSnooze = canSnooze,
            onSnooze = onSnooze,
        )
        WorkCallTag(call = call, brief = false)
        CallMarkdownText(
            raw = CallWords.title(call),
            strong = palette.ink,
            style = typography.ui(18.5f, FontWeight.SemiBold).copy(lineHeight = 23.sp),
            color = palette.ink,
            crew = crew,
            onOpenUrl = onOpenLink,
            onOpenAgent = onOpenAgent,
        )
        when (val work = call.work) {
            is CallWork.Request ->
                WorkRequestDetails(
                    core = core,
                    call = call,
                    request = work,
                    firstName = firstName,
                    crew = crew,
                    hostFiles = hostFiles,
                    onOpenArtifact = onOpenArtifact,
                    onOpenLink = onOpenLink,
                    onOpenAgent = onOpenAgent,
                )
            is CallWork.Status -> WorkStatusDetails(call = call, status = work, firstName = firstName)
            else -> Unit
        }
    }
}

@Composable
private fun WorkSenderCard(
    call: PersonCall,
    senderName: String,
    nowMs: Long,
    canSnooze: Boolean,
    onSnooze: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val shape = RoundedCornerShape(12.dp)
    val age = formatAgeShort(call.raisedAt, nowMs)
    val subtitle =
        when (val work = call.work) {
            is CallWork.Request -> {
                val note = call.fromNote?.trim()?.takeIf { it.isNotEmpty() }
                val agent = work.fromAgent?.trim()?.takeIf { it.isNotEmpty() }?.let { "via @${it.removePrefix("@")}" }
                listOfNotNull(note, agent, age).joinToString(" · ")
            }
            is CallWork.Status -> "On a work request you sent · $age"
            else -> age
        }

    Row(
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .clip(shape)
                .background(palette.raised)
                .border(1.dp, palette.border, shape)
                .padding(horizontal = 11.dp, vertical = 9.dp),
    ) {
        TeammateInitialMark(name = senderName, size = 28.dp)
        Column(verticalArrangement = Arrangement.spacedBy(2.dp), modifier = Modifier.weight(1f)) {
            Text(
                text = senderName,
                style = typography.ui(14f, FontWeight.Medium),
                color = palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                text = subtitle,
                style = typography.ui(12f),
                color = palette.tertiary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        if (canSnooze) {
            IconActionButton(
                onClick = {
                    Haptics.select()
                    onSnooze()
                },
                contentDescription = "Snooze ask",
                tint = palette.secondary,
                modifier = Modifier.size(30.dp),
            ) {
                BrandMark(PhoneIcons.Clock, size = 16.dp)
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun WorkRequestDetails(
    core: String,
    call: PersonCall,
    request: CallWork.Request,
    firstName: String,
    crew: AskCrew,
    hostFiles: HostFiles?,
    onOpenArtifact: (pageId: String, title: String) -> Unit,
    onOpenLink: (String) -> Unit,
    onOpenAgent: (String) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val details =
        remember(call) {
            call.context?.trim()?.takeIf { it.isNotEmpty() }
                ?: StoryDeckRules.parseQuestion(call).body?.trim()?.takeIf { it.isNotEmpty() }
        }
    val pages = remember(call.page, call.morePages) { CallWords.pages(call) }
    val files = request.files.orEmpty()

    if (details != null) {
        CallMarkdownText(
            raw = details,
            strong = palette.ink,
            style = typography.ui(14.5f).copy(lineHeight = 21.sp),
            color = palette.secondary,
            crew = crew,
            onOpenUrl = onOpenLink,
            onOpenAgent = onOpenAgent,
        )
    }

    if (pages.isNotEmpty() || files.isNotEmpty()) {
        Column(
            verticalArrangement = Arrangement.spacedBy(8.dp),
            modifier = Modifier.fillMaxWidth().padding(top = 4.dp),
        ) {
            Text(
                text = "ATTACHED",
                style = typography.ui(10.5f, FontWeight.SemiBold).copy(letterSpacing = 0.6.sp),
                color = palette.tertiary,
            )
            if (pages.isNotEmpty()) {
                CallPagesTile(core = core, call = call, hostFiles = hostFiles, onOpenArtifact = onOpenArtifact)
            }
            if (files.isNotEmpty()) {
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    files.forEach { path -> WorkFileChip(path = path) }
                }
            }
        }
    }

    val who = firstName.ifBlank { "them" }
    Text(
        text = "Research or Build adds a task and wakes @Chief. Discard tells $who you passed.",
        style = typography.ui(12.5f).copy(lineHeight = 18.sp),
        color = palette.tertiary,
        modifier = Modifier.padding(top = 4.dp),
    )
}

@Composable
private fun WorkFileChip(path: String) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val shape = RoundedCornerShape(8.dp)
    val name = remember(path) { WorkCallRules.fileBasename(path) }
    Row(
        horizontalArrangement = Arrangement.spacedBy(5.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .height(28.dp)
                .clip(shape)
                .background(palette.raised)
                .border(1.dp, palette.border, shape)
                .padding(horizontal = 8.dp),
    ) {
        BrandMark(vector = PhoneIcons.File, size = 12.dp, tint = palette.tertiary)
        Text(
            text = name,
            style = typography.ui(12f),
            color = palette.secondary,
            maxLines = 1,
            overflow = TextOverflow.MiddleEllipsis,
        )
    }
}

@Composable
private fun WorkStatusDetails(
    call: PersonCall,
    status: CallWork.Status,
    firstName: String,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Text(
        text = WorkCallRules.stageLine(status.stage, firstName, status.task),
        style = typography.ui(14.5f).copy(lineHeight = 21.sp),
        color = palette.secondary,
    )
    val note = call.fromNote?.trim()?.takeIf { it.isNotEmpty() }
    if (note != null) {
        val shape = RoundedCornerShape(10.dp)
        Column(
            verticalArrangement = Arrangement.spacedBy(4.dp),
            modifier =
                Modifier
                    .fillMaxWidth()
                    .padding(top = 2.dp)
                    .clip(shape)
                    .background(palette.composer)
                    .border(1.dp, palette.border, shape)
                    .padding(horizontal = 12.dp, vertical = 10.dp),
        ) {
            Text(
                text = "NOTE",
                style = typography.ui(10.5f, FontWeight.SemiBold).copy(letterSpacing = 0.6.sp),
                color = palette.tertiary,
            )
            Text(text = note, style = typography.ui(14f).copy(lineHeight = 20.sp), color = palette.ink)
        }
    }
}
