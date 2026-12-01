package com.nodelike.sikemux.asks

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import com.nodelike.sikemux.core.SnoozePreset
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.home.SnoozePresetRows
import kotlinx.coroutines.CancellationException

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AskSnoozeSheet(
    store: CallStore,
    core: String,
    onDismiss: () -> Unit,
    onPick: (Long) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    var presets by remember(core) { mutableStateOf<List<SnoozePreset>>(emptyList()) }
    var failed by remember(core) { mutableStateOf<String?>(null) }
    LaunchedEffect(core) {
        try {
            presets = store.askSnoozePresets(core)
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Exception) {
            failed = problemOf(error)
        }
    }
    SikemuxSheet(onDismissRequest = onDismiss) {
        Text(
            text = "Snooze this ask",
            style = typography.ui(16f, FontWeight.SemiBold),
            color = palette.ink,
            modifier = Modifier.padding(horizontal = SikemuxSpace.s2, vertical = SikemuxSpace.s1),
        )
        Column(modifier = Modifier.padding(top = SikemuxSpace.s1)) {
            SnoozePresetRows(presets = presets, onPick = onPick)
        }
        failed?.let {
            Text(
                text = it,
                style = typography.meta,
                color = palette.danger,
                modifier = Modifier.padding(horizontal = SikemuxSpace.s2, vertical = SikemuxSpace.s2),
            )
        }
    }
}
