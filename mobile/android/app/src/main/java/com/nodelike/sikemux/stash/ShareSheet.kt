package com.nodelike.sikemux.stash

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.ButtonKind
import com.nodelike.sikemux.design.ListRow
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SectionLabel
import com.nodelike.sikemux.design.SikemuxChip
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import com.nodelike.sikemux.home.AgentFaceMark
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

private const val DONE_MS = 900L
private const val MOST_NOTE = 2000

private sealed interface SharePhase {
    data object Ready : SharePhase

    data class Sending(val share: Float) : SharePhase

    data class Done(val title: String, val detail: String) : SharePhase

    data class Failed(val problem: String) : SharePhase
}

private data class Attempt(val target: StashTarget?, val done: SharePhase.Done)

typealias ShareSend = suspend (List<Outgoing>, String?, StashTarget?, (Float) -> Unit) -> Unit

/** What another app shared, with a note, each project's chief and Stash; a chief gets it unsent in its draft. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ShareSheet(
    shared: Shared,
    chiefs: List<ShareChief>,
    send: ShareSend,
    onDone: () -> Unit,
) {
    val haptics = LocalHaptics.current
    val scope = rememberCoroutineScope()
    val items = remember(shared) { shared.outgoing() }
    val sendable = remember(items) { items.filterNot { it.tooBig } }
    var note by remember { mutableStateOf("") }
    var phase by remember { mutableStateOf<SharePhase>(SharePhase.Ready) }
    var last by remember { mutableStateOf<Attempt?>(null) }
    val doubled = remember(chiefs) { chiefs.groupingBy { it.project }.eachCount().filterValues { it > 1 }.keys }

    LaunchedEffect(phase) {
        if (phase is SharePhase.Done) {
            delay(DONE_MS)
            onDone()
        }
    }

    fun go(attempt: Attempt) {
        if (sendable.isEmpty()) return
        haptics.sendMessage()
        last = attempt
        phase = SharePhase.Sending(0f)
        scope.launch {
            val sent =
                sent { send(sendable, note.trim().ifEmpty { null }, attempt.target) { phase = SharePhase.Sending(it) } }
            if (sent == null) haptics.streamDone() else haptics.errorReject()
            phase = sent ?: attempt.done
        }
    }

    fun toChief(chief: ShareChief) {
        go(Attempt(chief.target, SharePhase.Done("Added to @Chief's draft", draftPlace(chief, doubled))))
    }

    SikemuxSheet(onDismissRequest = onDone) {
        when (val now = phase) {
            is SharePhase.Done -> Settled(now.title, now.detail, failed = false, retry = null)
            is SharePhase.Failed ->
                Settled(
                    "Couldn't stash this",
                    now.problem,
                    failed = true,
                    retry = last?.let { { go(it) } },
                )
            else -> {
                val sending = now is SharePhase.Sending
                Column(
                    verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
                    modifier = Modifier.weight(1f, fill = false).verticalScroll(rememberScrollState()),
                ) {
                    SharePreview(items)
                    if (now is SharePhase.Sending) Progress(now.share)
                    TooBig(items.filter { it.tooBig })
                    Column(modifier = Modifier.alpha(if (sending) DIMMED else 1f)) {
                        NoteField(note, enabled = !sending) { note = it.take(MOST_NOTE) }
                        Chiefs(chiefs, doubled, onPick = if (sendable.isNotEmpty() && !sending) ::toChief else null)
                    }
                }
                ActionButton(
                    title = if (sending) "Stashing" else "Stash",
                    onClick = { go(Attempt(null, SharePhase.Done("Stashed", "Attach it from + in any chat."))) },
                    kind = ButtonKind.Primary,
                    busy = sending,
                    enabled = sendable.isNotEmpty(),
                    leadingIcon = { BrandMark(PhoneIcons.Stash, size = 17.dp) },
                    modifier = Modifier.padding(vertical = SikemuxSpace.s3),
                )
            }
        }
    }
}

private const val DIMMED = 0.5f

@Composable
private fun Chiefs(
    chiefs: List<ShareChief>,
    doubled: Set<String>,
    onPick: ((ShareChief) -> Unit)?,
) {
    if (chiefs.isEmpty()) return
    SectionLabel("Project chiefs")
    chiefs.forEach { chief ->
        ListRow(
            title = chief.project,
            detail = chief.hostName.takeIf { chief.project in doubled },
            mark = { AgentFaceMark(chief.provider) },
            onClick = onPick?.let { pick -> { pick(chief) } },
        )
    }
}

@Composable
private fun Settled(
    title: String,
    detail: String,
    failed: Boolean,
    retry: (() -> Unit)?,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier = Modifier.fillMaxWidth().padding(vertical = SikemuxSpace.s6),
    ) {
        BrandMark(
            vector = if (failed) PhoneIcons.CircleAlert else PhoneIcons.Check,
            size = 22.dp,
            tint = if (failed) palette.warn else palette.live,
        )
        Text(title, style = typography.heading, color = palette.ink)
        Text(detail, style = typography.meta, color = palette.tertiary)
        retry?.let {
            SikemuxChip(
                title = "Try again",
                onClick = it,
                modifier = Modifier.padding(top = SikemuxSpace.s3),
            )
        }
    }
}

@Composable
private fun Progress(share: Float) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxRadius.chip)
    Box(modifier = Modifier.fillMaxWidth().heightIn(min = 3.dp, max = 3.dp).background(palette.border, shape)) {
        Box(
            modifier =
                Modifier
                    .fillMaxWidth(share.coerceIn(0f, 1f))
                    .heightIn(min = 3.dp, max = 3.dp)
                    .background(palette.accent, shape),
        )
    }
}

/** Null once `sending` finished, or why it could not. */
private suspend fun sent(sending: suspend () -> Unit): SharePhase.Failed? =
    try {
        sending()
        null
    } catch (cancelled: CancellationException) {
        throw cancelled
    } catch (
        @Suppress("TooGenericExceptionCaught") failure: Exception,
    ) {
        SharePhase.Failed(problemOf(failure))
    }

private fun draftPlace(
    chief: ShareChief,
    doubled: Set<String>,
) = if (chief.project in doubled) "Unsent, in ${chief.project} on ${chief.hostName}" else "Unsent, in ${chief.project}"

@Composable
private fun TooBig(big: List<Outgoing>) {
    val first = big.firstOrNull() as? Outgoing.Upload ?: return
    val what = if (big.size == 1) first.file.name else "${big.size} files"
    val words = "$what ${if (big.size == 1) "is" else "are"} over 25 MB, too big to stash"
    Text(words, style = SikemuxTheme.typography.meta, color = SikemuxTheme.palette.warn)
}

@Composable
private fun NoteField(
    note: String,
    enabled: Boolean,
    onChange: (String) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val shape = RoundedCornerShape(SikemuxRadius.row)
    BasicTextField(
        value = note,
        onValueChange = onChange,
        enabled = enabled,
        textStyle = typography.body.copy(color = palette.ink),
        cursorBrush = SolidColor(palette.accent),
        modifier =
            Modifier
                .fillMaxWidth()
                .heightIn(min = 64.dp)
                .border(1.dp, palette.border, shape)
                .background(palette.raised, shape)
                .padding(SikemuxSpace.s3),
        decorationBox = { field ->
            Box {
                if (note.isEmpty()) Text("Add a note", style = typography.body, color = palette.tertiary)
                field()
            }
        },
    )
}
