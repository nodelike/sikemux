package com.nodelike.sikemux.stash

import android.content.ClipData
import android.content.ClipboardManager
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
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
import androidx.compose.foundation.text.BasicTextField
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
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalContext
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

private val ROW_SHAPE = RoundedCornerShape(SikemuxRadius.rowPress)
private val INPUT_SHAPE = RoundedCornerShape(SikemuxRadius.control)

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
    onAddNew: ((List<StashItem>) -> Unit)?,
    onClose: () -> Unit,
    onStashPrompt: (() -> Unit)? = null,
    manageOnly: Boolean = false,
    onAddQuickText: (suspend (String) -> Unit)? = null,
    onOpenUrl: ((String) -> Unit)? = null,
) {
    val stash by store.stash.collectAsState()
    val context = LocalContext.current
    val haptics = LocalHaptics.current
    val scope = rememberCoroutineScope()
    var fresh by remember { mutableStateOf(stash.fresh.map { it.id }.toSet()) }
    var removing by remember { mutableStateOf<StashItem?>(null) }
    var inspecting by remember { mutableStateOf<StashItem?>(null) }
    var adding by remember { mutableStateOf(false) }
    var draftText by remember { mutableStateOf("") }
    var saving by remember { mutableStateOf(false) }
    var notice by remember { mutableStateOf<String?>(null) }
    var problem by remember { mutableStateOf<String?>(null) }

    LaunchedEffect(store) {
        store.refresh()
        fresh = fresh + store.stash.value.fresh.map { it.id }
        store.see()
    }

    fun deleteItem(item: StashItem) {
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
    }

    SikemuxSheet(onDismissRequest = onClose) {
        val news = remember(stash.items, fresh) { stash.items.filter { it.id in fresh } }
        StashHeader(
            newCount = news.size,
            adding = adding,
            onAddNew = onAddNew?.let { fn -> { fn(news) } },
            onToggleAdd =
                onAddQuickText?.let {
                    {
                        adding = !adding
                        problem = null
                    }
                },
        )
        if (adding && onAddQuickText != null) {
            QuickAddRow(
                text = draftText,
                saving = saving,
                onTextChange = { draftText = it },
                onSave = {
                    val trimmed = draftText.trim()
                    if (trimmed.isEmpty() || saving) return@QuickAddRow
                    saving = true
                    problem = null
                    scope.launch {
                        try {
                            onAddQuickText(trimmed)
                            draftText = ""
                            adding = false
                            notice = "Saved to stash"
                        } catch (failure: AccountProblem) {
                            haptics.errorReject()
                            problem = failure.message
                        } finally {
                            saving = false
                        }
                    }
                },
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
        notice?.let { Text(it, style = SikemuxTheme.typography.meta, color = SikemuxTheme.palette.accent) }
        problem?.let { Text(it, style = SikemuxTheme.typography.meta, color = SikemuxTheme.palette.danger) }
        StashPickerBody(
            stash = stash,
            fresh = fresh,
            chosen = chosen,
            onRowClick = { item ->
                haptics.select()
                if (manageOnly) inspecting = item else onToggle(item)
            },
            onRowLongClick = { item ->
                haptics.longPressMenu()
                removing = item
            },
            onRetry = { scope.launch { store.refresh() } },
            modifier = Modifier.weight(1f, fill = false),
        )
    }
    StashItemDialogs(
        inspecting = inspecting,
        removing = removing,
        onDismissInspect = { inspecting = null },
        onDismissRemove = { removing = null },
        onOpenUrl = onOpenUrl,
        onCopy = { copyText ->
            context.getSystemService(ClipboardManager::class.java)
                ?.setPrimaryClip(ClipData.newPlainText("Stash", copyText))
            haptics.copy()
            notice = "Copied to clipboard"
        },
        onDelete = ::deleteItem,
    )
}

@Composable
private fun StashHeader(
    newCount: Int,
    adding: Boolean,
    onAddNew: (() -> Unit)?,
    onToggleAdd: (() -> Unit)?,
) {
    Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.fillMaxWidth().heightIn(min = 46.dp)) {
        Text(
            "Stash",
            style = SikemuxTheme.typography.heading,
            color = SikemuxTheme.palette.ink,
            modifier = Modifier.weight(1f),
        )
        if (onAddNew != null && newCount > 0) {
            SikemuxChip(title = "Add $newCount new", onClick = onAddNew, primary = true)
        } else if (onToggleAdd != null) {
            SikemuxChip(title = if (adding) "Cancel" else "Add", onClick = onToggleAdd, primary = !adding)
        }
    }
}

@Composable
private fun StashPickerBody(
    stash: Stash,
    fresh: Set<String>,
    chosen: List<String>,
    onRowClick: (StashItem) -> Unit,
    onRowLongClick: (StashItem) -> Unit,
    onRetry: () -> Unit,
    modifier: Modifier = Modifier,
) {
    when {
        stash.items.isNotEmpty() ->
            LazyColumn(verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s0), modifier = modifier) {
                items(stash.items, key = { it.id }, contentType = { it.kind }) { item ->
                    PickerRow(
                        item = item,
                        fresh = item.id in fresh,
                        order = chosen.indexOf(item.id) + 1,
                        onClick = { onRowClick(item) },
                        onLongClick = { onRowLongClick(item) },
                    )
                }
            }
        stash.phase == StashPhase.LOADING ->
            repeat(LOADING_ROWS) { ShimmerBlock(modifier = Modifier.fillMaxWidth().heightIn(min = 62.dp)) }
        stash.phase == StashPhase.OFFLINE ->
            Empty("Can't reach Sikemux", "Check the phone is online.") {
                SikemuxChip(title = "Try again", onClick = onRetry)
            }
        else -> Empty("Nothing stashed", EMPTY_STASH_DETAIL) {}
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun StashItemDialogs(
    inspecting: StashItem?,
    removing: StashItem?,
    onDismissInspect: () -> Unit,
    onDismissRemove: () -> Unit,
    onOpenUrl: ((String) -> Unit)?,
    onCopy: (String) -> Unit,
    onDelete: (StashItem) -> Unit,
) {
    inspecting?.let { item ->
        val copyText = item.url?.takeIf { it.isNotBlank() } ?: item.text?.takeIf { it.isNotBlank() } ?: item.title
        SikemuxSheet(onDismissRequest = onDismissInspect) {
            SheetLabel(item.title)
            if (item.kind == StashKind.LINK && !item.url.isNullOrBlank() && onOpenUrl != null) {
                SheetMenuItem(label = "Open link", onClick = {
                    onDismissInspect()
                    onOpenUrl(item.url)
                })
            }
            if (copyText.isNotBlank()) {
                SheetMenuItem(label = "Copy", onClick = {
                    onDismissInspect()
                    onCopy(copyText)
                })
            }
            SheetMenuItem(label = "Remove from stash", danger = true, onClick = {
                onDismissInspect()
                onDelete(item)
            })
        }
    }
    removing?.let { item ->
        SikemuxSheet(onDismissRequest = onDismissRemove) {
            SheetLabel("Remove from stash? ${item.title}")
            SheetMenuItem(label = "Remove", danger = true, onClick = {
                onDismissRemove()
                onDelete(item)
            })
        }
    }
}

@Composable
private fun QuickAddRow(
    text: String,
    saving: Boolean,
    onTextChange: (String) -> Unit,
    onSave: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier = Modifier.fillMaxWidth().padding(bottom = SikemuxSpace.s2),
    ) {
        Box(
            modifier =
                Modifier
                    .weight(1f)
                    .clip(INPUT_SHAPE)
                    .background(palette.raised)
                    .border(1.dp, palette.border, INPUT_SHAPE)
                    .padding(horizontal = SikemuxSpace.s3, vertical = SikemuxSpace.s2h),
        ) {
            if (text.isEmpty()) Text("Link or note…", style = typography.body, color = palette.tertiary)
            BasicTextField(
                value = text,
                onValueChange = onTextChange,
                singleLine = true,
                textStyle = typography.body.copy(color = palette.ink),
                cursorBrush = SolidColor(palette.accent),
                modifier = Modifier.fillMaxWidth(),
            )
        }
        SikemuxChip(title = if (saving) "Saving…" else "Save", onClick = onSave, primary = text.isNotBlank() && !saving)
    }
}

private const val LOADING_ROWS = 3
private const val EMPTY_STASH_DETAIL = "Share a link, a photo or a file to Sikemux from any app to keep it here."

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
    val nowMs = remember(item.id) { System.currentTimeMillis() }
    val subtitle = remember(item, nowMs) { item.note?.takeIf { it.isNotBlank() } ?: item.place(nowMs) }
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        modifier =
            Modifier
                .fillMaxWidth()
                .heightIn(min = 62.dp)
                .clip(ROW_SHAPE)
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
                subtitle,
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
                ) { Text("$order", style = typography.chip, color = palette.ground) }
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
