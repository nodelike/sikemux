package com.nodelike.sikemux.chat.transcript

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
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.ContentBlock
import com.nodelike.sikemux.core.EndedTask
import com.nodelike.sikemux.core.EndedTasks
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.ImageDecoders
import com.nodelike.sikemux.core.NoticeState
import com.nodelike.sikemux.core.PageRef
import com.nodelike.sikemux.core.WorkerPage
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics

@Composable
fun PageCardView(
    pages: List<PageRef>,
    by: String? = null,
    onOpenArtifact: ((String, String) -> Unit)? = null,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val shape = RoundedCornerShape(10.dp)
    val subtitle = by?.let { "${ChatWords.formatHandle(it)}'s artifact" } ?: "In Artifacts"

    Column(
        modifier =
            modifier
                .fillMaxWidth()
                .padding(vertical = 6.dp)
                .clip(shape)
                .background(palette.raised)
                .border(1.dp, palette.border, shape),
    ) {
        pages.forEachIndexed { idx, page ->
            if (idx > 0) Hairline(color = palette.border)
            Row(
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                verticalAlignment = Alignment.CenterVertically,
                modifier =
                    Modifier
                        .fillMaxWidth()
                        .then(
                            if (onOpenArtifact != null) {
                                Modifier.clickable {
                                    Haptics.tabSwitch()
                                    onOpenArtifact(page.id, page.title)
                                }
                            } else {
                                Modifier
                            },
                        )
                        .padding(horizontal = 10.dp, vertical = 8.dp),
            ) {
                BrandMark(vector = PhoneIcons.Presentation, size = 14.dp, tint = palette.inkDim)
                Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text(
                        text = page.title,
                        style = typography.ui(14f, FontWeight.Medium),
                        color = palette.ink,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Text(text = subtitle, style = typography.ui(12f), color = palette.inkFaint, maxLines = 1)
                }
                if (onOpenArtifact != null) {
                    BrandMark(vector = PhoneIcons.Chevron, size = 12.dp, tint = palette.rest)
                }
            }
        }
    }
}

@Composable
fun WorkerPageLineView(
    pages: List<WorkerPage>,
    onOpenArtifact: ((String, String) -> Unit)? = null,
) {
    val palette = SikemuxTheme.palette
    val name = pages.firstOrNull()?.name.orEmpty()
    val handle = ChatWords.formatHandle(name)
    val label = if (pages.size == 1) "$handle showed an artifact" else "$handle showed ${pages.size} artifacts"
    Column(modifier = Modifier.fillMaxWidth()) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.padding(start = 12.dp, top = 4.dp, bottom = 2.dp),
        ) {
            BrandMark(vector = PhoneIcons.Presentation, size = 12.dp, tint = palette.inkDim)
            Text(text = label, style = SikemuxTheme.typography.ui(12.5f), color = palette.inkDim, maxLines = 1)
        }
        PageCardView(
            pages = pages.map { PageRef(id = it.id, title = it.title) },
            by = name,
            onOpenArtifact = onOpenArtifact,
        )
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun EndedTasksRow(tasks: EndedTasks) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    var showSheet by remember { mutableStateOf(false) }
    val count = remember(tasks) { tasks.tasks.sumOf { it.times } }
    val title = if (count == 1L) "1 background task" else "$count background tasks"

    Row(
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .height(32.dp)
                .clickable {
                    Haptics.tabSwitch()
                    showSheet = true
                },
    ) {
        BrandMark(
            vector = if (tasks.failed > 0L) PhoneIcons.CircleAlert else PhoneIcons.CircleCheck,
            size = 15.dp,
            tint = if (tasks.failed > 0L) palette.danger else palette.live,
        )
        Text(text = title, style = typography.ui(13.5f, FontWeight.Medium), color = palette.ink)
        Row(horizontalArrangement = Arrangement.spacedBy(3.dp)) {
            tasks.tasks.flatMap { t -> List(t.times.toInt().coerceAtMost(16)) { t.state } }.take(16).forEach { st ->
                val dotColor =
                    when (st) {
                        NoticeState.COMPLETED -> palette.live.copy(alpha = 0.85f)
                        NoticeState.FAILED -> palette.danger
                        else -> palette.inkFaint
                    }
                Box(modifier = Modifier.size(6.dp).clip(CircleShape).background(dotColor))
            }
        }
        BrandMark(vector = PhoneIcons.Chevron, size = 11.dp, tint = palette.tertiary)
    }

    if (showSheet) {
        SikemuxSheet(onDismissRequest = { showSheet = false }) {
            Text(text = "Background tasks", style = typography.heading, color = palette.ink)
            Spacer(modifier = Modifier.height(8.dp))
            tasks.tasks.forEachIndexed { idx, task ->
                if (idx > 0) Hairline(color = palette.border)
                EndedTaskSheetRow(task)
            }
        }
    }
}

@Composable
private fun EndedTaskSheetRow(task: EndedTask) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    var open by remember { mutableStateOf(false) }
    Column(
        modifier =
            Modifier
                .fillMaxWidth()
                .then(if (task.summary != null) Modifier.clickable { open = !open } else Modifier)
                .padding(vertical = 10.dp),
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
            val icon =
                when (task.state) {
                    NoticeState.COMPLETED -> PhoneIcons.Check
                    NoticeState.FAILED -> PhoneIcons.Close
                    else -> if (task.taskType == "monitor") PhoneIcons.Eye else PhoneIcons.Run
                }
            val tint =
                when (task.state) {
                    NoticeState.COMPLETED -> palette.live.copy(alpha = 0.85f)
                    NoticeState.FAILED -> palette.danger
                    else -> palette.inkFaint
                }
            BrandMark(vector = icon, size = 15.dp, tint = tint)
            Text(
                text = task.name.replaceFirstChar { it.uppercaseChar() },
                style = typography.ui(15f),
                color = if (task.state == NoticeState.STOPPED) palette.tertiary else palette.secondary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            if (task.times > 1L) {
                Text(text = "×${task.times}", style = typography.mono(12f), color = palette.tertiary)
            }
            if (task.summary != null) {
                BrandMark(
                    vector = PhoneIcons.Chevron,
                    size = 11.dp,
                    tint = palette.inkFaint,
                    modifier = Modifier.rotate(if (open) 90f else 0f),
                )
            }
        }
        if (open && task.summary != null) {
            Text(
                text = task.summary,
                style = typography.ui(13.5f),
                color = palette.inkDim,
                modifier = Modifier.padding(start = 25.dp, top = 4.dp),
            )
        }
    }
}

@Composable
fun ContentBlockView(
    block: ContentBlock,
    core: String?,
    fileCache: HostFiles?,
    onOpenImage: (ImageBitmap, String) -> Unit,
) {
    val palette = SikemuxTheme.palette
    when (block) {
        is ContentBlock.Text ->
            if (block.text.isNotBlank()) {
                MarkdownRenderer(blocks = plainBlocks(block.text), style = ProseStyle.prose(palette))
            }
        is ContentBlock.Image -> ContentImageBlock(block, core, fileCache, onOpenImage)
        is ContentBlock.ResourceLink -> {
            val name = block.title ?: block.name
            val path = HostFileRules.imagePath(block.uri)
            if (path != null && core != null && fileCache != null) {
                HostPictureCard(core = core, path = path, name = name, fileCache = fileCache, onOpenImage = onOpenImage)
            } else {
                ResourceChipView(name = name, isImage = block.mimeType?.startsWith("image/") == true)
            }
        }
        is ContentBlock.Resource ->
            ResourceChipView(name = block.resource.uri.substringAfterLast('/'), isImage = false)
        else -> Unit
    }
}

@Composable
private fun ContentImageBlock(
    block: ContentBlock.Image,
    core: String?,
    fileCache: HostFiles?,
    onOpenImage: (ImageBitmap, String) -> Unit,
) {
    val data = block.data
    if (data != null && block.mimeType.startsWith("image/")) {
        var img by remember(data) { mutableStateOf<ImageBitmap?>(null) }
        LaunchedEffect(data) { img = ImageDecoders.decodeBase64(data) }
        val name = HostFileRules.attachmentName(block.mimeType)
        val loaded = img
        if (loaded != null) {
            InlinePictureCard(image = loaded, name = name, onClick = { onOpenImage(loaded, name) })
        } else {
            ResourceChipView(name = name, isImage = true)
        }
        return
    }
    val path = block.uri?.let(HostFileRules::imagePath)
    val name = block.uri?.substringAfterLast('/') ?: HostFileRules.attachmentName(block.mimeType)
    if (path != null && core != null && fileCache != null) {
        HostPictureCard(core = core, path = path, name = name, fileCache = fileCache, onOpenImage = onOpenImage)
    } else {
        ResourceChipView(name = name, isImage = true)
    }
}

@Composable
private fun HostPictureCard(
    core: String,
    path: String,
    name: String,
    fileCache: HostFiles,
    onOpenImage: (ImageBitmap, String) -> Unit,
) {
    var img by remember(path) { mutableStateOf<ImageBitmap?>(null) }
    LaunchedEffect(core, path) {
        img = fileCache.readImage(core, path)
    }
    val loaded = img
    if (loaded != null) {
        InlinePictureCard(image = loaded, name = name, onClick = { onOpenImage(loaded, name) })
    } else {
        ResourceChipView(name = name, isImage = true)
    }
}

@Composable
private fun InlinePictureCard(
    image: ImageBitmap,
    name: String,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    Image(
        bitmap = image,
        contentDescription = name,
        contentScale = ContentScale.Fit,
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(vertical = 6.dp)
                .aspectRatio(4f / 3f)
                .clip(RoundedCornerShape(8.dp))
                .background(palette.sunken)
                .clickable(onClick = onClick),
    )
}

@Composable
fun ResourceChipView(
    name: String,
    isImage: Boolean,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(8.dp)
    Row(
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            modifier
                .padding(vertical = 4.dp)
                .clip(shape)
                .background(palette.raised)
                .border(1.dp, palette.border, shape)
                .padding(horizontal = 10.dp, vertical = 7.dp),
    ) {
        BrandMark(vector = if (isImage) PhoneIcons.Image else PhoneIcons.File, size = 14.dp, tint = palette.inkDim)
        Text(
            text = name,
            style = SikemuxTheme.typography.mono(12f),
            color = palette.ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}
