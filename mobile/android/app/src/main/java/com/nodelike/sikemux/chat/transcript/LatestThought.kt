package com.nodelike.sikemux.chat.transcript

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.text.style.TextOverflow
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxTheme
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.filterNotNull

private const val PEEK_READ_MS = 900L
private const val PEEK_STEP_MS = SikemuxMotion.DUR_3_MS

@Immutable
private data class PeekStep(val step: Int, val words: String)

// The next sentence rises in over the last, which stays long enough to read.
@Composable
internal fun LatestThought(
    peek: String?,
    modifier: Modifier = Modifier,
) {
    val latest by rememberUpdatedState(peek)
    var shown by remember { mutableStateOf(PeekStep(0, peek.orEmpty())) }
    LaunchedEffect(Unit) {
        snapshotFlow { latest }.filterNotNull().collect { next ->
            val same = ThoughtSentences.same(shown.words, next)
            shown = PeekStep(if (same) shown.step else shown.step + 1, next)
            if (!same) delay(PEEK_READ_MS)
        }
    }
    val still = SikemuxTheme.reducedMotion
    AnimatedContent(
        targetState = shown,
        contentKey = { it.step },
        transitionSpec = {
            val motion =
                if (still) {
                    EnterTransition.None togetherWith ExitTransition.None
                } else {
                    (slideInVertically(tween(PEEK_STEP_MS)) { it / 2 } + fadeIn(tween(PEEK_STEP_MS)))
                        .togetherWith(
                            slideOutVertically(tween(PEEK_STEP_MS)) { -it / 2 } +
                                fadeOut(tween(PEEK_STEP_MS)),
                        )
                }
            motion using null
        },
        label = "latestThought",
        modifier = modifier.fillMaxWidth().clipToBounds(),
    ) { said ->
        Text(
            text = said.words,
            style = SikemuxTheme.typography.ui(12f),
            color = SikemuxTheme.palette.tertiary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.fillMaxWidth(),
        )
    }
}
