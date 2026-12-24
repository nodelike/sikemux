package com.nodelike.sikemux.design

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay

private const val TOAST_MS = 2_400L

// Home keeps its round New chat button in the bottom corner.
private val ABOVE_CORNER_BUTTON = 76.dp

@Immutable
private data class ToastNote(
    val text: String,
    val done: Boolean,
    val turn: Int,
)

/** The app's one passing note, for something that just finished or did not. */
@Stable
class ToastState {
    private var note by mutableStateOf<ToastNote?>(null)
    private var visible by mutableStateOf(false)

    fun show(
        text: String,
        done: Boolean = true,
    ) {
        note = ToastNote(text, done, turn = (note?.turn ?: 0) + 1)
        visible = true
    }

    @Composable
    fun Host() {
        LaunchedEffect(note) {
            delay(TOAST_MS)
            visible = false
        }
        Box(
            contentAlignment = Alignment.BottomCenter,
            modifier = Modifier.fillMaxSize().navigationBarsPadding().imePadding(),
        ) {
            AnimatedVisibility(
                visible = visible,
                enter = fadeIn(),
                exit = fadeOut(),
                modifier = Modifier.padding(horizontal = SikemuxSpace.s5).padding(bottom = ABOVE_CORNER_BUTTON),
            ) {
                note?.let { Capsule(it) }
            }
        }
    }
}

val LocalToast = staticCompositionLocalOf { ToastState() }

@Composable
private fun Capsule(note: ToastNote) {
    val palette = SikemuxTheme.palette
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .widthIn(max = 346.dp)
                .background(palette.raised, CircleShape)
                .border(1.dp, palette.borderStrong, CircleShape)
                .padding(horizontal = SikemuxSpace.s4, vertical = 11.dp)
                .semantics(mergeDescendants = true) { liveRegion = LiveRegionMode.Polite },
    ) {
        if (note.done) BrandMark(vector = PhoneIcons.CircleCheck, size = 16.dp, tint = palette.live)
        Text(
            text = note.text,
            style = SikemuxTheme.typography.ui(13f, FontWeight.Medium),
            color = palette.ink,
        )
    }
}
