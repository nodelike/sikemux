package com.nodelike.sikemux.home

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch

private const val AWAY_NOTE_MS = 6_000L

@Immutable
data class AwayNoteState(
    val text: String,
    val failed: Boolean = false,
    val onUndo: (() -> Unit)? = null,
)

@Stable
class AwayToastController(
    private val scope: CoroutineScope,
) {
    private val _note = MutableStateFlow<AwayNoteState?>(null)
    val note: StateFlow<AwayNoteState?> = _note.asStateFlow()
    private var clearJob: Job? = null

    fun show(next: AwayNoteState) {
        clearJob?.cancel()
        _note.value = next
        clearJob =
            scope.launch {
                delay(AWAY_NOTE_MS)
                _note.value = null
            }
    }

    fun dismiss() {
        clearJob?.cancel()
        _note.value = null
    }
}

@Composable
fun AwayNoteBanner(
    controller: AwayToastController,
    modifier: Modifier = Modifier,
) {
    val shown by controller.note.collectAsState()
    val current = shown ?: return
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current
    val shape = RoundedCornerShape(SikemuxRadius.control)

    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            modifier
                .padding(top = SikemuxSpace.s2h)
                .height(36.dp)
                .clip(shape)
                .background(palette.raised)
                .border(1.dp, palette.border, shape)
                .padding(start = SikemuxSpace.s3, end = SikemuxSpace.s1),
    ) {
        Text(
            text = current.text,
            style = typography.ui(13.5f, FontWeight.Medium),
            color = if (current.failed) palette.danger else palette.ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        val undo = current.onUndo
        if (undo != null) {
            Box(
                contentAlignment = Alignment.Center,
                modifier =
                    Modifier
                        .height(28.dp)
                        .clip(RoundedCornerShape(SikemuxRadius.trackItem))
                        .clickable(
                            role = Role.Button,
                            onClick = {
                                haptics.tabSwitch()
                                undo()
                                controller.dismiss()
                            },
                        )
                        .padding(horizontal = SikemuxSpace.s2h),
            ) {
                Text(
                    text = "Undo",
                    style = typography.ui(13.5f, FontWeight.SemiBold),
                    color = palette.ink,
                )
            }
        }
    }
}
