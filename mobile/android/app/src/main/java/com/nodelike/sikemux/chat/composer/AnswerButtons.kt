package com.nodelike.sikemux.chat.composer

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme

/** What `Ask in chat` does on an ask's composer, and whether there is anything to ask with. */
@Immutable
class AskInChat(
    val enabled: Boolean,
    val action: () -> Unit,
)

// `Ask in chat`, which leaves the ask open, then the filled `Answer`, which settles it.
@Composable
internal fun AnswerButtons(
    ask: AskInChat,
    dim: Boolean,
    onAnswer: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier =
                Modifier
                    .height(32.dp)
                    .alpha(if (ask.enabled) 1f else DIMMED)
                    .clip(CircleShape)
                    .border(1.dp, palette.borderStrong, CircleShape)
                    .clickable(enabled = ask.enabled, role = Role.Button, onClick = ask.action)
                    .padding(horizontal = 12.dp),
        ) {
            Text(text = "Ask in chat", style = typography.ui(13.5f, FontWeight.Medium), color = palette.secondary)
        }
        Row(
            horizontalArrangement = Arrangement.spacedBy(5.dp),
            verticalAlignment = Alignment.CenterVertically,
            modifier =
                Modifier
                    .height(32.dp)
                    .alpha(if (dim) DIMMED else 1f)
                    .clip(CircleShape)
                    .background(palette.ink)
                    .clickable(role = Role.Button, onClick = onAnswer)
                    .padding(start = 13.dp, end = 11.dp),
        ) {
            Text(text = "Answer", style = typography.ui(13.5f, FontWeight.SemiBold), color = palette.ground)
            BrandMark(vector = PhoneIcons.ArrowUp, size = 14.dp, tint = palette.ground)
        }
    }
}

private const val DIMMED = 0.38f
