package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.core.ChatPart
import com.nodelike.sikemux.core.ImageDecoders
import com.nodelike.sikemux.core.ToolDetail
import com.nodelike.sikemux.core.ToolOutput
import com.nodelike.sikemux.core.ToolStatus
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.mixedWith
import com.nodelike.sikemux.haptics.Haptics
import kotlinx.coroutines.delay

internal val ChatPart.Tool.shellCommand: String?
    get() = if (tool.kind == "execute") tool.title.trim() else null

internal val ChatPart.Tool.hasDetail: Boolean
    get() {
        val command = shellCommand
        return diff != null || output != null || failure != null ||
            (command != null && (tool.isRunning || command != tool.row.target))
    }

@Composable
internal fun ToolDetailSection(
    part: ChatPart.Tool,
    command: String?,
    group: String,
    isFoldOpen: (String, Boolean) -> Boolean,
    setFold: (String, Boolean) -> Unit,
    loadDetail: (suspend (String, Boolean) -> ToolDetail)?,
    onOpenImage: (ImageBitmap, String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    var detail by remember(part.tool.toolCallId) { mutableStateOf<ToolDetail?>(null) }
    var problem by remember(part.tool.toolCallId) { mutableStateOf<String?>(null) }

    LaunchedEffect(part.tool.toolCallId, part.tool.isRunning, part.output?.lines) {
        if (loadDetail == null) {
            problem = "the host is not here to send it"
            return@LaunchedEffect
        }
        try {
            detail = loadDetail(part.tool.toolCallId, !part.tool.isRunning)
            problem = null
        } catch (error: Exception) {
            problem = problemOf(error)
        }
    }

    val waiting = if (detail != null) null else problem?.let { "Could not load it: $it" } ?: "Loading…"
    Box(modifier = modifier.fillMaxWidth()) {
        when {
            part.diff != null ->
                DiffBody(
                    lines = detail?.diff?.lines.orEmpty(),
                    foldKey = "$group/${part.id}/diff",
                    waiting = if (detail?.diff != null) null else waiting,
                    isFoldOpen = isFoldOpen,
                    setFold = setFold,
                )
            command != null || part.output != null ->
                ToolTerminalOutput(
                    part = part,
                    command = command,
                    group = group,
                    output = detail?.output,
                    waiting = if (part.output != null) waiting else null,
                    isFoldOpen = isFoldOpen,
                    setFold = setFold,
                    onOpenImage = onOpenImage,
                )
            else ->
                SelectionContainer {
                    Text(
                        text = part.failure.orEmpty(),
                        style = SikemuxTheme.typography.mono(11f).copy(lineHeight = 17.sp),
                        color = palette.danger,
                    )
                }
        }
    }
}

@Composable
private fun ToolTerminalOutput(
    part: ChatPart.Tool,
    command: String?,
    group: String,
    output: ToolOutput?,
    waiting: String?,
    isFoldOpen: (String, Boolean) -> Boolean,
    setFold: (String, Boolean) -> Unit,
    onOpenImage: (ImageBitmap, String) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val context = LocalContext.current
    val trimmed = remember(output?.text) { output?.text.orEmpty().trimEnd('\n') }
    val lines = remember(trimmed) { if (trimmed.isEmpty()) emptyList() else trimmed.split('\n') }
    val folds = lines.size > 8
    val wholeKey = "$group/${part.id}/whole"
    val whole = isFoldOpen(wholeKey, false)
    val shown = remember(lines, folds, whole) { if (folds && !whole) lines.takeLast(8).joinToString("\n") else trimmed }
    val exitText = toolExitLabel(part)
    var decodedImage by remember(output?.image?.data) { mutableStateOf<ImageBitmap?>(null) }
    LaunchedEffect(output?.image?.data) {
        decodedImage = output?.image?.data?.let { ImageDecoders.decodeBase64(it) }
    }

    Column(verticalArrangement = Arrangement.spacedBy(4.dp), modifier = Modifier.fillMaxWidth()) {
        if (command != null) {
            ToolCommandBar(command = command) {
                copyToClipboard(context, command, label = "Command")
                Haptics.copy()
            }
        }
        if (exitText != null || lines.isNotEmpty()) {
            ToolOutputMetaBar(
                exitText = exitText,
                lineCount = lines.size,
                folds = folds,
                whole = whole,
                canCopy = shown.isNotEmpty(),
                onToggleWhole = { setFold(wholeKey, !whole) },
                onCopy = {
                    copyToClipboard(context, trimmed, label = "Output")
                    Haptics.copy()
                },
            )
        }
        decodedImage?.let { img ->
            Image(
                bitmap = img,
                contentDescription = "Tool output image",
                contentScale = ContentScale.Fit,
                modifier =
                    Modifier
                        .fillMaxWidth()
                        .heightIn(max = 260.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .background(palette.sunken)
                        .clickable { onOpenImage(img, "attachment.png") },
            )
        }
        ToolOutputBody(
            shown = shown,
            whole = whole,
            waiting = waiting,
            hasOutput = part.output != null && output?.image == null,
        )
        if ((output?.cut ?: part.output?.cut) == true && (!folds || whole)) {
            Text(
                text = "The rest of the output was not kept",
                style = typography.ui(10.5f),
                color = palette.inkFaint,
            )
        }
    }
}

private fun toolExitLabel(part: ChatPart.Tool): String? =
    if (part.tool.status == ToolStatus.FAILED) {
        part.output?.exitCode?.let { "exit $it" } ?: "failed"
    } else {
        null
    }

@Composable
private fun ToolCommandBar(
    command: String,
    onCopy: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    var copied by remember { mutableStateOf(false) }
    LaunchedEffect(copied) {
        if (copied) {
            delay(1_200L)
            copied = false
        }
    }
    Row(
        horizontalArrangement = Arrangement.spacedBy(7.dp),
        verticalAlignment = Alignment.Top,
        modifier =
            Modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(8.dp))
                .background(palette.sunken)
                .padding(start = 12.dp, end = 4.dp, top = 6.dp, bottom = 6.dp),
    ) {
        Text(text = "$", style = typography.mono(11.5f), color = palette.toolRun)
        Text(
            text = command,
            style = typography.mono(11.5f).copy(lineHeight = 17.sp),
            color = palette.ink,
            modifier = Modifier.weight(1f),
        )
        CopyPillButton(
            copied = copied,
            onClick = {
                onCopy()
                copied = true
            },
        )
    }
}

@Composable
private fun ToolOutputMetaBar(
    exitText: String?,
    lineCount: Int,
    folds: Boolean,
    whole: Boolean,
    canCopy: Boolean,
    onToggleWhole: () -> Unit,
    onCopy: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    var copied by remember { mutableStateOf(false) }
    LaunchedEffect(copied) {
        if (copied) {
            delay(1_200L)
            copied = false
        }
    }
    Row(
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().height(28.dp),
    ) {
        if (exitText != null) {
            Text(
                text = exitText,
                style = typography.mono(11f),
                color = palette.danger.mixedWith(palette.ink, 0.7f),
                modifier =
                    Modifier
                        .clip(CircleShape)
                        .background(palette.danger.copy(alpha = 0.12f))
                        .padding(horizontal = 7.dp, vertical = 1.dp),
            )
        }
        if (lineCount > 0) {
            Text(
                text = if (lineCount == 1) "1 line" else "$lineCount lines",
                style = typography.ui(12f),
                color = palette.inkFaint,
            )
        }
        Spacer(modifier = Modifier.weight(1f))
        if (folds) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(5.dp),
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.clickable(onClick = onToggleWhole),
            ) {
                BrandMark(
                    vector = PhoneIcons.Chevron,
                    size = 9.dp,
                    tint = palette.inkDim,
                    modifier = Modifier.rotate(if (whole) 90f else 0f),
                )
                Text(
                    text = if (whole) "Show less" else "Show all",
                    style = typography.ui(12f),
                    color = palette.inkDim,
                )
            }
        }
        if (canCopy) {
            CopyPillButton(
                copied = copied,
                onClick = {
                    onCopy()
                    copied = true
                },
            )
        }
    }
}

@Composable
private fun ToolOutputBody(
    shown: String,
    whole: Boolean,
    waiting: String?,
    hasOutput: Boolean,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    when {
        shown.isNotEmpty() ->
            Box(
                modifier =
                    Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(8.dp))
                        .background(palette.sunken),
            ) {
                val hScroll = rememberScrollState()
                val vScroll = rememberScrollState()
                val scrollMod =
                    if (whole) {
                        Modifier.heightIn(max = 320.dp).verticalScroll(vScroll).horizontalScroll(hScroll)
                    } else {
                        Modifier.horizontalScroll(hScroll)
                    }
                SelectionContainer {
                    Text(
                        text = shown,
                        style = typography.mono(11.5f).copy(lineHeight = 19.sp),
                        color = palette.secondary,
                        softWrap = false,
                        modifier = scrollMod.padding(horizontal = 12.dp, vertical = 10.dp),
                    )
                }
            }
        waiting != null -> Text(text = waiting, style = typography.ui(10.5f), color = palette.inkFaint)
        hasOutput -> Text(text = "No output", style = typography.ui(10.5f), color = palette.inkFaint)
    }
}
