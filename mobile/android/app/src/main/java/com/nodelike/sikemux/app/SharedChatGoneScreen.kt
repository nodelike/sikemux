package com.nodelike.sikemux.app

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme

/** What an old shared-chat link opens now that chats are no longer shared. */
@Composable
internal fun SharedChatGoneScreen(onBack: () -> Unit) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Column(Modifier.fillMaxSize().background(palette.ground).statusBarsPadding().navigationBarsPadding()) {
        Row(
            modifier = Modifier.fillMaxWidth().padding(horizontal = SikemuxSpace.s2, vertical = SikemuxSpace.s1),
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            IconActionButton(onClick = onBack, contentDescription = "Back", tint = palette.ink) {
                BrandMark(PhoneIcons.Back, size = 18.dp, tint = palette.ink)
            }
            Text("Shared chat", style = typography.ui(16f, FontWeight.SemiBold), color = palette.ink)
        }
        Hairline()
        Column(
            modifier = Modifier.fillMaxSize().padding(SikemuxSpace.s4),
            verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2, Alignment.CenterVertically),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            BrandMark(PhoneIcons.Unlink, size = 24.dp, tint = palette.inkDim)
            Text("This chat is no longer shared", style = typography.meta, color = palette.tertiary)
        }
    }
}
