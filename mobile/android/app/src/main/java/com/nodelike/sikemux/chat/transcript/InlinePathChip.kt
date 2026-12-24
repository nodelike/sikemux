package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PathChip
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SheetMenuItem
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics

@Composable
internal fun InlinePathChip(
    name: String,
    path: String,
    onOpenImage: (() -> Unit)?,
) {
    var showingPath by remember { mutableStateOf(false) }
    PathChip(
        name = name,
        onClick = {
            Haptics.select()
            if (onOpenImage != null) onOpenImage() else showingPath = true
        },
        modifier = Modifier.fillMaxHeight(),
    )
    if (showingPath) PathSheet(path = path, onDismiss = { showingPath = false })
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun PathSheet(
    path: String,
    onDismiss: () -> Unit,
) {
    val context = LocalContext.current
    SikemuxSheet(onDismissRequest = onDismiss) {
        Column(verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3), modifier = Modifier.fillMaxWidth()) {
            SelectionContainer {
                Text(text = path, style = SikemuxTheme.typography.mono(13f), color = SikemuxTheme.palette.ink)
            }
            SheetMenuItem(
                label = "Copy path",
                leadingIcon = { BrandMark(vector = PhoneIcons.Copy, size = 18.dp) },
                onClick = {
                    Haptics.copy()
                    copyToClipboard(context, path, label = "Path")
                    onDismiss()
                },
            )
        }
    }
}
