package com.nodelike.sikemux.chat.composer

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.AgentNeed
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme

// What a new chat waits for on its host, and the way round it.
@Composable
internal fun AgentNeedNote(
    need: AgentNeed,
    title: String,
    hint: String?,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val icon =
        when (need) {
            AgentNeed.SignIn -> PhoneIcons.Key
            AgentNeed.Install -> PhoneIcons.Download
        }
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(4.dp),
        modifier = Modifier.semantics(mergeDescendants = true) {},
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(7.dp), verticalAlignment = Alignment.CenterVertically) {
            BrandMark(vector = icon, size = 14.dp, tint = palette.tertiary)
            Text(
                text = title,
                style = typography.ui(14f, FontWeight.Medium),
                color = palette.secondary,
                textAlign = TextAlign.Center,
                modifier = Modifier.weight(1f, fill = false),
            )
        }
        hint?.let {
            Text(text = it, style = typography.meta, color = palette.tertiary, textAlign = TextAlign.Center)
        }
    }
}
