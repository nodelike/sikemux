package com.nodelike.sikemux.browser

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.BrowserTabSummary
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics

@Composable
internal fun BrowserTabGrid(
    core: String,
    tabs: List<BrowserTabSummary>,
    shownId: String?,
    canClose: Boolean,
    onPick: (String) -> Unit,
    onClose: (String) -> Unit,
    onNew: () -> Unit,
    onDone: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    Column(modifier = modifier.fillMaxSize().background(palette.ground)) {
        Text(
            text = if (tabs.size == 1) "1 tab" else "${tabs.size} tabs",
            style = SikemuxTheme.typography.ui(15f, FontWeight.SemiBold),
            color = palette.ink,
            modifier = Modifier.padding(horizontal = SikemuxSpace.s4, vertical = SikemuxSpace.s3),
        )
        LazyVerticalGrid(
            columns = GridCells.Fixed(2),
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
            verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
            contentPadding = PaddingValues(horizontal = SikemuxSpace.s4, vertical = SikemuxSpace.s1),
            modifier = Modifier.weight(1f),
        ) {
            items(tabs, key = { it.id }) { tab ->
                TabCard(
                    core = core,
                    tab = tab,
                    shown = tab.id == shownId,
                    canClose = canClose,
                    onPick = { onPick(tab.id) },
                    onClose = { onClose(tab.id) },
                )
            }
        }
        Hairline()
        Row(
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.fillMaxWidth().padding(horizontal = SikemuxSpace.s4, vertical = SikemuxSpace.s2h),
        ) {
            DockButton(label = "+ New tab", filled = false, onClick = onNew)
            DockButton(label = "Done", filled = true, onClick = onDone)
        }
    }
}

@Composable
private fun TabCard(
    core: String,
    tab: BrowserTabSummary,
    shown: Boolean,
    canClose: Boolean,
    onPick: () -> Unit,
    onClose: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxRadius.card)
    Column(
        modifier =
            Modifier
                .clip(shape)
                .background(palette.raised)
                .border(if (shown) 2.dp else 1.dp, if (shown) palette.accent else palette.border, shape)
                .clickable(role = Role.Button) {
                    Haptics.select()
                    onPick()
                }.padding(SikemuxSpace.s1h),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
            modifier = Modifier.fillMaxWidth().height(28.dp).padding(start = SikemuxSpace.s1),
        ) {
            TabFavicon(tab = tab, size = 14.dp)
            Text(
                text = tab.shownTitle,
                style = SikemuxTheme.typography.ui(12.5f, FontWeight.Medium),
                color = palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            if (canClose) {
                IconActionButton(
                    onClick = onClose,
                    contentDescription = "Close ${tab.shownTitle}",
                    tint = palette.tertiary,
                    modifier = Modifier.size(28.dp),
                ) { BrandMark(PhoneIcons.Close, size = 11.dp) }
            }
        }
        TabPreview(core = core, tab = tab)
    }
}

@Composable
private fun TabPreview(
    core: String,
    tab: BrowserTabSummary,
) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxRadius.row)
    val thumb = BrowserThumbs.frame(core, tab.id)
    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier.fillMaxWidth().height(176.dp).clip(shape).background(palette.sunken),
    ) {
        if (thumb != null) {
            Image(
                bitmap = thumb,
                contentDescription = null,
                contentScale = ContentScale.Crop,
                alignment = Alignment.TopStart,
                modifier = Modifier.fillMaxSize(),
            )
        } else {
            Column(
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
            ) {
                TabFavicon(tab = tab, size = 30.dp)
                Text(
                    text = tab.domain,
                    style = SikemuxTheme.typography.mono(10.5f),
                    color = palette.tertiary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
    }
}

@Composable
private fun TabFavicon(
    tab: BrowserTabSummary,
    size: Dp,
) {
    val icon = BrowserThumbs.icon(tab.favicon)
    if (icon != null) {
        Image(
            bitmap = icon,
            contentDescription = null,
            modifier = Modifier.size(size).clip(RoundedCornerShape(size / 5)),
        )
    } else {
        BrandMark(PhoneIcons.Globe, size = size, tint = SikemuxTheme.palette.tertiary)
    }
}

@Composable
private fun DockButton(
    label: String,
    filled: Boolean,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    Text(
        text = label,
        style = SikemuxTheme.typography.ui(14f, FontWeight.SemiBold),
        color = if (filled) palette.ground else palette.ink,
        modifier =
            Modifier
                .clip(CircleShape)
                .background(if (filled) palette.accent else palette.raised)
                .border(1.dp, if (filled) palette.accent else palette.border, CircleShape)
                .clickable(role = Role.Button) {
                    Haptics.select()
                    onClick()
                }.padding(horizontal = SikemuxSpace.s4, vertical = SikemuxSpace.s2),
    )
}
