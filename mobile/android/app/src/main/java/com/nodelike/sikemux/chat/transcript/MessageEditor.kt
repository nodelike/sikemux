package com.nodelike.sikemux.chat.transcript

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
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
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
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.core.SentContext
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.InlinePill
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun SentAttachmentsRow(
    paths: List<String>,
    onOpenHostImage: (String) -> Unit,
) {
    val palette = SikemuxTheme.palette
    FlowRow(
        horizontalArrangement = Arrangement.spacedBy(6.dp, Alignment.End),
        verticalArrangement = Arrangement.spacedBy(4.dp),
        modifier = Modifier.fillMaxWidth().padding(bottom = 6.dp),
    ) {
        paths.forEach { path ->
            val name = path.substringAfterLast('/')
            val imagePath = HostFileRules.imagePath(path)
            InlinePill(
                label = name,
                textSizeSp = 12f,
                onClick = imagePath?.let { p -> { onOpenHostImage(p) } },
                mark = {
                    BrandMark(
                        vector = if (imagePath != null) PhoneIcons.Image else PhoneIcons.File,
                        size = 12.dp,
                        tint = palette.tertiary,
                    )
                },
            )
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun SentContextRow(items: List<SentContext>) {
    val palette = SikemuxTheme.palette
    FlowRow(
        horizontalArrangement = Arrangement.spacedBy(6.dp, Alignment.End),
        verticalArrangement = Arrangement.spacedBy(4.dp),
        modifier = Modifier.fillMaxWidth().padding(bottom = 6.dp),
    ) {
        items.forEach { item ->
            InlinePill(
                label = item.tracked?.let { "#${it.number}" } ?: item.title,
                title = item.tracked?.title,
                textSizeSp = 12f,
                mark = { BrandMark(vector = PhoneIcons.File, size = 12.dp, tint = palette.tertiary) },
            )
        }
    }
}

@Composable
internal fun MessageEditorBox(
    rowId: String,
    initialText: String,
    bubbleFill: Color,
    bubbleShape: RoundedCornerShape,
    onCancel: () -> Unit,
    onSend: (String) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    var draft by remember(rowId) { mutableStateOf(initialText) }
    val trimmed = draft.trim()
    Column(
        horizontalAlignment = Alignment.End,
        verticalArrangement = Arrangement.spacedBy(8.dp),
        modifier =
            Modifier
                .fillMaxWidth(0.86f)
                .clip(bubbleShape)
                .background(bubbleFill)
                .border(1.dp, palette.borderSelected, bubbleShape)
                .padding(horizontal = 14.dp, vertical = 10.dp),
    ) {
        BasicTextField(
            value = draft,
            onValueChange = { draft = it },
            textStyle = typography.ui(14f).copy(color = palette.ink, lineHeight = 22.sp),
            cursorBrush = SolidColor(palette.accent),
            maxLines = 10,
            modifier = Modifier.fillMaxWidth(),
        )
        Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            Box(
                contentAlignment = Alignment.Center,
                modifier =
                    Modifier
                        .height(30.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .border(1.dp, palette.borderStrong, RoundedCornerShape(8.dp))
                        .clickable(onClick = onCancel)
                        .padding(horizontal = 12.dp),
            ) {
                Text(text = "Cancel", style = typography.ui(13f, FontWeight.SemiBold), color = palette.ink)
            }
            Box(
                contentAlignment = Alignment.Center,
                modifier =
                    Modifier
                        .height(30.dp)
                        .alpha(if (trimmed.isEmpty()) 0.5f else 1f)
                        .clip(RoundedCornerShape(8.dp))
                        .background(palette.ink)
                        .clickable(enabled = trimmed.isNotEmpty()) { onSend(trimmed) }
                        .padding(horizontal = 12.dp),
            ) {
                Text(text = "Send", style = typography.ui(13f, FontWeight.SemiBold), color = palette.sunken)
            }
        }
    }
}
