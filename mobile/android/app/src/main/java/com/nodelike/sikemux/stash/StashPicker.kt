package com.nodelike.sikemux.stash

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.auth.AccountProblem
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SheetLabel
import com.nodelike.sikemux.design.SheetMenuItem
import com.nodelike.sikemux.design.ShimmerBlock
import com.nodelike.sikemux.design.SikemuxChip
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.launch

/**
 * The stash, newest first, to pick items from for the next message; `chosen` are numbered in the order picked.
 * What came in since the person last looked is marked new, and opening it counts as looking.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun StashPicker(
    store: StashStore,
    chosen: List<String>,
    onToggle: (StashItem) -> Unit,
    onAddNew: (List<StashItem>) -> Unit,
    onClose: () -> Unit,
    onStashPrompt: (() -> Unit)? = null,
) {
    val stash by store.stash.collectAsState()
    val haptics = LocalHaptics.current
    val scope = rememberCoroutineScope()
    var fresh by remember { mutableStateOf(stash.fresh.map { it.id }.toSet()) }
    var removing by remember { mutableStateOf<StashItem?>(null) }
    var problem by remember { mutableStateOf<String?>(null) }

    LaunchedEffect(store) {
        store.refresh()
        fresh = fresh + store.stash.value.fresh.map { it.id }
        store.see()
    }

    SikemuxSheet(onDismissRequest = onClose) {
        val news = stash.items.filter { it.id in fresh }
        Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.fillMaxWidth().heightIn(min = 46.dp)) {
            Text(
                "Stash",
                style = SikemuxTheme.typography.heading,
                color = SikemuxTheme.palette.ink,
                modifier = Modifier.weight(1f),
            )
            if (news.isNotEmpty()) {
                SikemuxChip(
                    title = "Add ${news.size} new",
                    onClick = { onAddNew(news) },
                    primary = true,
                )
            }
        }
        onStashPrompt?.let {
            ActionButton(
                title = "Stash this prompt",
                onClick = it,
                leadingIcon = { BrandMark(PhoneIcons.Stash, size = 16.dp) },
                modifier = Modifier.padding(bottom = SikemuxSpace.s2),
            )
        }
        problem?.let { Text(it, style = SikemuxTheme.typography.meta, color = SikemuxTheme.palette.danger) }
        when {
            stash.items.isNotEmpty() ->
                LazyColumn(
                    verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s0),
                    modifier = Modifier.weight(1f, fill = false),
                ) {
                    items(stash.items, key = { it.id }) { item ->
                        PickerRow(
                            item = item,
                            fresh = item.id in fresh,
                            order = chosen.indexOf(item.id) + 1,
                            onClick = {
                                haptics.tabSwitch()
                                onToggle(item)
                            },
                            onLongClick = {
                                haptics.longPressMenu()
                                removing = item
                            },
                        )
                    }
                }
            stash.phase == StashPhase.LOADING ->
                repeat(LOADING_ROWS) {
                    ShimmerBlock(modifier = Modifier.fillMaxWidth().heightIn(min = 62.dp))
                }
            stash.phase == StashPhase.OFFLINE ->
                Empty("Can't reach Sikemux", "Check the phone is online.") {
                    SikemuxChip(title = "Try again", onClick = { scope.launch { store.refresh() } })
                }
            else ->
                Empty(
                    "Nothing stashed",
                    "Share a link, a photo or a file to Sikemux from any app to keep it here.",
                ) {}
        }
    }

    removing?.let { item ->
        SikemuxSheet(onDismissRequest = { removing = null }) {
            SheetLabel("Remove from stash? ${item.title}")
            SheetMenuItem(label = "Remove", danger = true, onClick = {
                removing = null
                scope.launch {
                    problem =
                        try {
                            store.remove(item.id)
                            null
                        } catch (failure: AccountProblem) {
                            haptics.errorReject()
                            "Couldn't remove it: ${failure.message}"
                        }
                }
            })
        }
    }
}

private const val LOADING_ROWS = 3

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun PickerRow(
    item: StashItem,
    fresh: Boolean,
    order: Int,
    onClick: () -> Unit,
    onLongClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val shape = RoundedCornerShape(SikemuxRadius.rowPress)
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        modifier =
            Modifier
                .fillMaxWidth()
                .heightIn(min = 62.dp)
                .clip(shape)
                .background(if (order > 0) palette.selected else palette.ground)
                .combinedClickable(onClick = onClick, onLongClick = onLongClick, onLongClickLabel = "Remove from stash")
                .padding(SikemuxSpace.s2),
    ) {
        StashFace(item, size = 46.dp)
        Column(modifier = Modifier.weight(1f)) {
            Text(
                item.title,
                style = typography.row,
                color = palette.ink,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                item.note?.takeIf { it.isNotBlank() } ?: item.place(System.currentTimeMillis()),
                style = typography.meta,
                color = palette.tertiary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        when {
            order > 0 ->
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier.size(22.dp).background(palette.accent, CircleShape),
                ) {
                    Text("$order", style = typography.chip, color = palette.ground)
                }
            fresh -> Text("NEW", style = typography.label, color = palette.accent)
        }
    }
}

@Composable
private fun Empty(
    title: String,
    detail: String,
    extra: @Composable () -> Unit,
) {
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier = Modifier.fillMaxWidth().padding(vertical = SikemuxSpace.s6),
    ) {
        Text(title, style = SikemuxTheme.typography.heading, color = SikemuxTheme.palette.ink)
        Text(detail, style = SikemuxTheme.typography.body, color = SikemuxTheme.palette.tertiary)
        extra()
    }
}
