package com.nodelike.sikemux.artifacts

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.widget.Toast
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.PageShare
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.ButtonKind
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SegmentedTrack
import com.nodelike.sikemux.design.SheetLabel
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.TrackOption
import com.nodelike.sikemux.design.TrackOptions
import com.nodelike.sikemux.haptics.Haptics

private const val HOUR_MS = 3_600_000L
private const val DAY_MS = 24 * HOUR_MS

private val lifetimes =
    TrackOptions(
        listOf(
            TrackOption(DAY_MS, "24h"),
            TrackOption(7 * DAY_MS, "7d"),
            TrackOption(30 * DAY_MS, "30d"),
        ),
    )

private val viewers =
    TrackOptions(
        listOf(
            TrackOption(false, ArtifactWords.ACCOUNTS),
            TrackOption(true, ArtifactWords.ANYONE),
        ),
    )

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ArtifactShareSheet(
    store: ArtifactStore,
    item: ArtifactItem,
    onDismiss: () -> Unit,
) {
    val context = LocalContext.current
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    var lifetimeMs by rememberSaveable { mutableStateOf(7 * DAY_MS) }
    var anyone by rememberSaveable { mutableStateOf(item.shared?.anyone ?: true) }
    var busy by remember { mutableStateOf<String?>(null) }
    val shared = item.shared
    SikemuxSheet(onDismissRequest = onDismiss) {
        Column(
            verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
            modifier = Modifier.padding(horizontal = SikemuxSpace.s4, vertical = SikemuxSpace.s2),
        ) {
            if (shared != null) LinkRow(context, shared)
            SheetLabel(ArtifactWords.LASTS)
            SegmentedTrack(lifetimes, lifetimeMs, onSelect = {
                Haptics.tabSwitch()
                lifetimeMs = it
            })
            SheetLabel(ArtifactWords.WHO_CAN_VIEW)
            SegmentedTrack(viewers, anyone, onSelect = {
                Haptics.tabSwitch()
                anyone = it
            })
            Text(
                text = if (anyone) ArtifactWords.ANYONE_EXPLAINER else ArtifactWords.ACCOUNTS_EXPLAINER,
                style = typography.meta,
                color = palette.secondary,
            )
            Text(text = ArtifactWords.SEALED, style = typography.meta, color = palette.tertiary)
            shared?.problem?.let { Text(text = it, style = typography.meta, color = palette.danger) }
            val create = {
                busy = ArtifactWords.CREATING_LINK
                store.share(item, lifetimeMs, anyone) { result ->
                    busy = null
                    result
                        .onSuccess {
                            Haptics.askApprove()
                            toast(context, ArtifactWords.LINK_READY)
                            sendLink(context, item, it)
                        }.onFailure {
                            Haptics.errorReject()
                            toast(context, it.message ?: ArtifactWords.COULD_NOT_KEEP)
                        }
                }
            }
            ActionButton(
                title = busy.takeIf { it == ArtifactWords.CREATING_LINK } ?: ArtifactWords.CREATE_LINK,
                onClick = create,
                kind = if (shared == null) ButtonKind.Primary else ButtonKind.Neutral,
                busy = busy == ArtifactWords.CREATING_LINK,
                enabled = busy == null,
                modifier = Modifier.fillMaxWidth(),
            )
            if (shared != null) {
                ActionButton(
                    title = ArtifactWords.SHARE_LINK,
                    onClick = {
                        Haptics.tabSwitch()
                        sendLink(context, item, shared)
                    },
                    kind = ButtonKind.Primary,
                    enabled = busy == null,
                    modifier = Modifier.fillMaxWidth(),
                )
                ActionButton(
                    title = busy.takeIf { it == ArtifactWords.STOPPING } ?: ArtifactWords.STOP_SHARING,
                    onClick = {
                        busy = ArtifactWords.STOPPING
                        Haptics.askDeny()
                        store.stopShare(item) { problem ->
                            busy = null
                            if (problem != null) {
                                Haptics.errorReject()
                                toast(context, problem)
                            }
                        }
                    },
                    kind = ButtonKind.Danger,
                    busy = busy == ArtifactWords.STOPPING,
                    enabled = busy == null,
                    modifier = Modifier.fillMaxWidth(),
                )
            }
        }
    }
}

@Composable
private fun LinkRow(
    context: Context,
    shared: PageShare,
) {
    val palette = SikemuxTheme.palette
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier =
            Modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(SikemuxRadius.control))
                .background(palette.raised)
                .padding(start = SikemuxSpace.s3),
    ) {
        Icon(PhoneIcons.Link, contentDescription = null, tint = palette.accent, modifier = Modifier.size(16.dp))
        Column(modifier = Modifier.weight(1f)) {
            Text(
                text = shared.url,
                style = SikemuxTheme.typography.mono(12.5f),
                color = palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                text = ArtifactWords.endsIn(shared.expiresAt, System.currentTimeMillis()),
                style = SikemuxTheme.typography.meta,
                color = palette.tertiary,
            )
        }
        IconActionButton(
            onClick = { copyLink(context, shared.url) },
            contentDescription = ArtifactWords.COPY_LINK,
            tint = palette.secondary,
            icon = { Icon(PhoneIcons.Copy, contentDescription = null, modifier = Modifier.size(18.dp)) },
        )
    }
}

private fun copyLink(
    context: Context,
    url: String,
) {
    val clipboard = context.getSystemService(ClipboardManager::class.java) ?: return
    clipboard.setPrimaryClip(ClipData.newPlainText(ArtifactWords.LINK_FOR, url))
    Haptics.copy()
    toast(context, ArtifactWords.COPIED)
}

private fun sendLink(
    context: Context,
    item: ArtifactItem,
    shared: PageShare,
) {
    val send =
        Intent(Intent.ACTION_SEND)
            .setType("text/plain")
            .putExtra(Intent.EXTRA_SUBJECT, item.title)
            .putExtra(Intent.EXTRA_TEXT, shared.url)
    context.startActivity(Intent.createChooser(send, ArtifactWords.SHARE_LINK))
}

private fun toast(
    context: Context,
    words: String,
) = Toast.makeText(context, words, Toast.LENGTH_SHORT).show()
