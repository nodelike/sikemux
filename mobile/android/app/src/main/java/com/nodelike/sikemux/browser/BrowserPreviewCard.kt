package com.nodelike.sikemux.browser

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.nodelike.sikemux.core.CallTab
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics

@Composable
fun BrowserPreviewCard(
    hub: Hub,
    core: String,
    tab: CallTab,
    canInteract: Boolean,
    onTakeOver: () -> Unit,
    onOpenUrlFallback: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val scope = rememberCoroutineScope()
    val controller =
        remember(hub, core, tab.tabId, tab.agentId) {
            BrowserStreamController(
                hub = hub,
                core = core,
                tabId = tab.tabId,
                agentId = tab.agentId,
                tier = BrowserStreamTier.CardPreview,
                scope = scope,
            )
        }
    DisposableEffect(controller) {
        controller.start()
        onDispose { controller.stop(notifyHandback = false) }
    }
    val streamState by controller.state.collectAsStateWithLifecycle()
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val shape = RoundedCornerShape(SikemuxRadius.card)
    val unavailable = streamState as? BrowserStreamState.Unavailable
    val live = streamState as? BrowserStreamState.Live

    if (unavailable?.olderCore == true) {
        BrowserUrlFallbackRow(
            url = tab.url,
            detail = "Open on your Mac or browser to continue.",
            onOpen = { onOpenUrlFallback(tab.url) },
            modifier = modifier,
        )
        return
    }

    Column(
        modifier =
            modifier
                .fillMaxWidth()
                .clip(shape)
                .background(palette.sunken)
                .border(1.dp, palette.border, shape),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
            modifier =
                Modifier
                    .fillMaxWidth()
                    .background(palette.raised)
                    .padding(horizontal = SikemuxSpace.s3, vertical = SikemuxSpace.s2),
        ) {
            Box(
                modifier =
                    Modifier
                        .size(7.dp)
                        .clip(CircleShape)
                        .background(if (live != null) palette.live else palette.warn),
            )
            Text(
                text = if (live != null) "LIVE" else "TAB",
                style = typography.mono(10.5f),
                color = if (live != null) palette.live else palette.tertiary,
            )
            Text(
                text = live?.frame?.url?.ifBlank { tab.url } ?: tab.url,
                style = typography.meta,
                color = palette.secondary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
        }
        Box(
            contentAlignment = Alignment.Center,
            modifier =
                Modifier
                    .fillMaxWidth()
                    .aspectRatio(16f / 10f)
                    .heightIn(min = 148.dp, max = 220.dp)
                    .background(palette.ground)
                    .clickable(enabled = canInteract && unavailable == null, role = Role.Button) {
                        Haptics.tabSwitch()
                        onTakeOver()
                    },
        ) {
            val bitmap = live?.frame?.bitmap
            if (bitmap != null) {
                Image(
                    bitmap = bitmap,
                    contentDescription = live.frame.title.ifBlank { "Live browser tab" },
                    contentScale = ContentScale.Crop,
                    modifier = Modifier.fillMaxSize(),
                )
            } else if (unavailable != null) {
                Column(
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s1),
                    modifier = Modifier.padding(SikemuxSpace.s4),
                ) {
                    Text(
                        text = unavailable.reason,
                        style = typography.meta,
                        color = palette.tertiary,
                        maxLines = 3,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            } else {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
                ) {
                    CircularProgressIndicator(
                        color = palette.accent,
                        strokeWidth = 2.dp,
                        modifier = Modifier.size(16.dp),
                    )
                    Text(
                        text = "Connecting to live tab…",
                        style = typography.meta,
                        color = palette.tertiary,
                    )
                }
            }
        }
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
            modifier =
                Modifier
                    .fillMaxWidth()
                    .background(palette.overlay)
                    .padding(horizontal = SikemuxSpace.s3, vertical = SikemuxSpace.s2),
        ) {
            BrandMark(vector = PhoneIcons.Shield, size = 13.dp, tint = palette.tertiary)
            Text(
                text = "Encrypted over iroh",
                style = typography.meta,
                color = palette.tertiary,
                maxLines = 1,
            )
            Spacer(modifier = Modifier.weight(1f))
            if (unavailable != null) {
                Text(
                    text = "Open URL",
                    style = typography.ui(13.5f, FontWeight.SemiBold),
                    color = palette.accent,
                    modifier =
                        Modifier
                            .clip(RoundedCornerShape(SikemuxRadius.chip))
                            .clickable(role = Role.Button) { onOpenUrlFallback(tab.url) }
                            .padding(horizontal = SikemuxSpace.s2, vertical = SikemuxSpace.s1),
                )
            } else {
                Text(
                    text = "Take over live",
                    style = typography.ui(13.5f, FontWeight.SemiBold),
                    color = palette.ground,
                    modifier =
                        Modifier
                            .clip(RoundedCornerShape(SikemuxRadius.chip))
                            .background(if (canInteract) palette.accent else palette.raised)
                            .clickable(enabled = canInteract, role = Role.Button) {
                                Haptics.tabSwitch()
                                onTakeOver()
                            }.padding(horizontal = SikemuxSpace.s3, vertical = SikemuxSpace.s1h),
                )
            }
        }
    }
}

@Composable
private fun BrowserUrlFallbackRow(
    url: String,
    detail: String,
    onOpen: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val shape = RoundedCornerShape(SikemuxRadius.row)
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
        modifier =
            modifier
                .fillMaxWidth()
                .clip(shape)
                .background(palette.overlay)
                .border(1.dp, palette.border, shape)
                .clickable(role = Role.Button, onClick = onOpen)
                .padding(horizontal = SikemuxSpace.s3, vertical = SikemuxSpace.s2h),
    ) {
        BrandMark(vector = PhoneIcons.External, size = 18.dp, tint = palette.accent)
        Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(
                text = url,
                style = typography.ui(14f, FontWeight.Medium),
                color = palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                text = detail,
                style = typography.meta,
                color = palette.tertiary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}
