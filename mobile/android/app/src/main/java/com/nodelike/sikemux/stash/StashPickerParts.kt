package com.nodelike.sikemux.stash

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.SheetLabel
import com.nodelike.sikemux.design.SheetMenuItem
import com.nodelike.sikemux.design.SikemuxChip
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme

private val INPUT_SHAPE = RoundedCornerShape(SikemuxRadius.control)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun StashItemDialogs(
    inspecting: StashItem?,
    removing: StashItem?,
    onDismissInspect: () -> Unit,
    onDismissRemove: () -> Unit,
    onOpenUrl: ((String) -> Unit)?,
    onCopy: (String) -> Unit,
    onDelete: (StashItem) -> Unit,
) {
    inspecting?.let { item ->
        val copyText = item.url?.takeIf { it.isNotBlank() } ?: item.text?.takeIf { it.isNotBlank() } ?: item.title
        SikemuxSheet(onDismissRequest = onDismissInspect) {
            SheetLabel(item.title)
            Column(verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2)) {
                if (item.kind == StashKind.Link && !item.url.isNullOrBlank() && onOpenUrl != null) {
                    SheetMenuItem(label = "Open link", onClick = {
                        onDismissInspect()
                        onOpenUrl(item.url)
                    })
                }
                if (copyText.isNotBlank()) {
                    SheetMenuItem(label = "Copy", onClick = {
                        onDismissInspect()
                        onCopy(copyText)
                    })
                }
                SheetMenuItem(label = "Remove from stash", danger = true, onClick = {
                    onDismissInspect()
                    onDelete(item)
                })
            }
        }
    }
    removing?.let { item ->
        SikemuxSheet(onDismissRequest = onDismissRemove) {
            SheetLabel("Remove from stash? ${item.title}")
            SheetMenuItem(label = "Remove", danger = true, onClick = {
                onDismissRemove()
                onDelete(item)
            })
        }
    }
}

@Composable
internal fun QuickAddRow(
    text: String,
    saving: Boolean,
    onTextChange: (String) -> Unit,
    onSave: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier = Modifier.fillMaxWidth().padding(bottom = SikemuxSpace.s2),
    ) {
        Box(
            modifier =
                Modifier
                    .weight(1f)
                    .clip(INPUT_SHAPE)
                    .background(palette.raised)
                    .border(1.dp, palette.border, INPUT_SHAPE)
                    .padding(horizontal = SikemuxSpace.s3, vertical = SikemuxSpace.s2h),
        ) {
            if (text.isEmpty()) Text("Link or note…", style = typography.body, color = palette.tertiary)
            BasicTextField(
                value = text,
                onValueChange = onTextChange,
                singleLine = true,
                textStyle = typography.body.copy(color = palette.ink),
                cursorBrush = SolidColor(palette.accent),
                modifier = Modifier.fillMaxWidth(),
            )
        }
        SikemuxChip(title = if (saving) "Saving…" else "Save", onClick = onSave, primary = text.isNotBlank() && !saving)
    }
}
