package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.HostFiles
import com.nodelike.sikemux.core.HostPicture
import com.nodelike.sikemux.core.MdElement
import com.nodelike.sikemux.core.MdNode
import com.nodelike.sikemux.core.WhyChip
import com.nodelike.sikemux.design.ShimmerBlock
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxTheme
import kotlin.math.max

/** The host a reply came from, which fetches the pictures its markdown shows. */
@Immutable
data class MarkdownPictures(
    val core: String,
    val files: HostFiles,
)

/** The longest side a picture is sent to the phone at, so a big screenshot stays cheap to fetch and draw. */
private const val PICTURE_EDGE_PX = 1_280

/** Pictures are drawn as the Mac's retina screenshots are, two pixels to a point. */
private const val PIXELS_PER_DP = 2f

@Immutable
private data class StripPicture(
    val img: MdElement.Img,
    val picture: HostPicture,
    val link: String?,
) {
    val label: String
        get() =
            img.alt.ifBlank {
                when (picture) {
                    is HostPicture.OnHost -> picture.path.substringAfterLast('/')
                    is HostPicture.OnWeb -> picture.url.substringAfterLast('/').substringBefore('?')
                }
            }

    fun cacheKey(core: String): String =
        when (picture) {
            is HostPicture.OnHost -> "$core|host:${picture.path}"
            is HostPicture.OnWeb -> "$core|web:${picture.url}"
        }
}

private sealed interface ProsePiece {
    data class Words(val nodes: List<MdNode>, val skipFindChars: Int) : ProsePiece

    data class Strip(val items: List<StripPicture>) : ProsePiece
}

/** A paragraph whose pictures are drawn as strips where they sit, between the runs of text around them. */
@Composable
internal fun ProseWithPictures(
    nodes: List<MdNode>,
    style: ProseStyle,
    crew: TranscriptCrew,
    whyChips: List<WhyChip>,
    marks: FindMarks?,
    callbacks: MarkdownCallbacks,
) {
    val pictures = callbacks.pictures
    val isLight = SikemuxTheme.palette.isLight
    val pieces =
        remember(nodes, pictures != null, isLight) {
            if (pictures != null) prosePieces(nodes, isLight) else null
        }
    if (pictures == null || pieces == null) {
        RichProseText(nodes, style, crew, whyChips, marks, callbacks)
        return
    }
    Column(verticalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
        for (piece in pieces) {
            when (piece) {
                is ProsePiece.Words ->
                    RichProseText(
                        nodes = piece.nodes,
                        style = style,
                        crew = crew,
                        whyChips = whyChips,
                        marks = marks,
                        callbacks = callbacks,
                        skipFindChars = piece.skipFindChars,
                    )
                is ProsePiece.Strip -> PictureStripView(piece.items, pictures, callbacks)
            }
        }
    }
}

private fun pictureIn(
    node: MdNode,
    isLight: Boolean,
): StripPicture? {
    var link: String? = null
    val img =
        when (val el = (node as? MdNode.Element)?.value) {
            is MdElement.Img -> el
            is MdElement.A -> {
                link = HostFileRules.openableUrl(el.href)
                el.c.singleOrNull()?.let { (it as? MdNode.Element)?.value as? MdElement.Img }
            }
            else -> null
        } ?: return null
    val src = (if (isLight) img.light else img.dark) ?: img.src
    val web = HostFileRules.openableUrl(src)?.takeIf { it.startsWith("http", ignoreCase = true) }
    val picture = web?.let(HostPicture::OnWeb) ?: HostFileRules.imagePath(src)?.let(HostPicture::OnHost)
    return picture?.let { StripPicture(img = img, picture = it, link = link) }
}

/** Splits a paragraph around its picture strips, collapsing consecutive pictures with only blank gaps into one strip. */
private fun prosePieces(
    nodes: List<MdNode>,
    isLight: Boolean,
): List<ProsePiece>? {
    val found = nodes.map { pictureIn(it, isLight) }
    if (found.all { it == null }) return null
    val pieces = ArrayList<ProsePiece>()
    var runStart = 0
    var counted = 0

    fun closeRun(end: Int) {
        val run = nodes.subList(runStart, end)
        val chars = FindText.words(MdElement.P(run), false)
        val lead = run.indexOfFirst { !isBlank(it) }
        if (lead >= 0) {
            val skipped = FindText.words(MdElement.P(run.subList(0, lead)), false).length
            val last = run.indexOfLast { !isBlank(it) }
            pieces.add(ProsePiece.Words(run.subList(lead, last + 1), counted + skipped))
        }
        counted += chars.length
    }

    found.forEachIndexed { index, hit ->
        if (hit != null) {
            closeRun(index)
            val previous = pieces.lastOrNull()
            if (previous is ProsePiece.Strip) {
                pieces[pieces.lastIndex] = ProsePiece.Strip(previous.items + hit)
            } else {
                pieces.add(ProsePiece.Strip(listOf(hit)))
            }
            runStart = index + 1
        }
    }
    closeRun(nodes.size)
    return pieces
}

private fun isBlank(node: MdNode): Boolean =
    when (node) {
        is MdNode.Text -> node.value.isBlank()
        is MdNode.Element -> node.value == MdElement.Br
    }

@Composable
private fun PictureStripView(
    items: List<StripPicture>,
    pictures: MarkdownPictures,
    callbacks: MarkdownCallbacks,
) {
    val measured = remember(items, pictures.core) { mutableStateMapOf<String, PictureSize>() }
    var singleFailed by remember(items, pictures.core) { mutableStateOf(false) }

    if (items.size == 1 && singleFailed) {
        val only = items[0]
        ResourceChipView(
            name = only.label,
            isImage = true,
            modifier =
                Modifier
                    .padding(vertical = 4.dp)
                    .clickable { openStripPicture(only, null, callbacks) },
        )
        return
    }

    val naturals =
        items.map { item ->
            val key = item.cacheKey(pictures.core)
            measured[key]
                ?: PictureNaturalSizes.get(key)
                ?: explicitSize(item.img)
                ?: pictures.files.cachedPicture(pictures.core, item.picture, PICTURE_EDGE_PX)?.let { bitmap ->
                    bitmapNaturalSize(bitmap).also { PictureNaturalSizes.put(key, it) }
                }
                ?: UNSIZED_PICTURE
        }

    BoxWithConstraints(modifier = Modifier.fillMaxWidth().padding(vertical = 4.dp)) {
        val rows = computeStripRows(naturals, maxWidth.value)
        Column(
            verticalArrangement = Arrangement.spacedBy(STRIP_GAP_DP.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            modifier = Modifier.fillMaxWidth(),
        ) {
            for (row in rows) {
                Row(horizontalArrangement = Arrangement.spacedBy(STRIP_GAP_DP.dp)) {
                    for (tile in row) {
                        val item = items[tile.index]
                        val key = item.cacheKey(pictures.core)
                        StripPictureTile(
                            item = item,
                            pictures = pictures,
                            callbacks = callbacks,
                            modifier = Modifier.size(tile.widthDp.dp, tile.heightDp.dp),
                            onMeasured = { size ->
                                PictureNaturalSizes.put(key, size)
                                if (measured[key] != size) measured[key] = size
                            },
                            onFailed = {
                                if (items.size == 1) singleFailed = true
                            },
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun StripPictureTile(
    item: StripPicture,
    pictures: MarkdownPictures,
    callbacks: MarkdownCallbacks,
    modifier: Modifier,
    onMeasured: (PictureSize) -> Unit,
    onFailed: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxRadius.row)
    var image by remember(pictures, item.picture) {
        mutableStateOf(pictures.files.cachedPicture(pictures.core, item.picture, PICTURE_EDGE_PX))
    }
    var failed by remember(pictures, item.picture) { mutableStateOf(false) }

    LaunchedEffect(pictures, item.picture) {
        val existing = image
        if (existing != null) {
            onMeasured(bitmapNaturalSize(existing))
            return@LaunchedEffect
        }
        val decoded = pictures.files.readPicture(pictures.core, item.picture, PICTURE_EDGE_PX)
        if (decoded != null) {
            image = decoded
            onMeasured(bitmapNaturalSize(decoded))
        } else {
            failed = true
            onFailed()
        }
    }

    val shown = image
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            modifier
                .clip(shape)
                .background(palette.raised)
                .border(1.dp, palette.border, shape)
                .clickable(onClickLabel = "Open ${item.label}") {
                    openStripPicture(item, shown, callbacks)
                },
    ) {
        when {
            shown != null ->
                Image(
                    bitmap = shown,
                    contentDescription = item.label,
                    contentScale = ContentScale.Fit,
                    modifier = Modifier.fillMaxSize(),
                )
            failed ->
                ResourceChipView(
                    name = item.label,
                    isImage = true,
                    modifier = Modifier.padding(horizontal = 8.dp),
                )
            else ->
                ShimmerBlock(
                    cornerRadius = SikemuxRadius.row,
                    modifier = Modifier.fillMaxSize(),
                )
        }
    }
}

private val SENT_PICTURE_MAX = PictureSize(widthDp = 192f, heightDp = 108f)

/** A picture the person sent along, small and at its own shape; a tap opens it over the chat. */
@Composable
internal fun SentPicture(
    path: String,
    pictures: MarkdownPictures,
    callbacks: MarkdownCallbacks,
) {
    val item =
        remember(path) { StripPicture(MdElement.Img(src = path, alt = ""), HostPicture.OnHost(path), link = null) }
    val key = item.cacheKey(pictures.core)
    var natural by remember(key) { mutableStateOf(PictureNaturalSizes.get(key)) }
    var failed by remember(key) { mutableStateOf(false) }
    if (failed) {
        ResourceChipView(
            name = item.label,
            isImage = true,
            modifier = Modifier.clickable { openStripPicture(item, null, callbacks) },
        )
        return
    }
    val size = natural ?: SENT_PICTURE_MAX
    val scale = minOf(SENT_PICTURE_MAX.widthDp / size.widthDp, SENT_PICTURE_MAX.heightDp / size.heightDp, 1f)
    StripPictureTile(
        item = item,
        pictures = pictures,
        callbacks = callbacks,
        modifier = Modifier.size((size.widthDp * scale).dp, (size.heightDp * scale).dp),
        onMeasured = {
            PictureNaturalSizes.put(key, it)
            natural = it
        },
        onFailed = { failed = true },
    )
}

private fun explicitSize(img: MdElement.Img): PictureSize? {
    val w = img.width?.toFloat() ?: return null
    val h = img.height?.toFloat() ?: return null
    if (w <= 0f || h <= 0f) return null
    return PictureSize(widthDp = w, heightDp = h)
}

private fun bitmapNaturalSize(bitmap: ImageBitmap): PictureSize =
    PictureSize(
        widthDp = max(bitmap.width / PIXELS_PER_DP, 1f),
        heightDp = max(bitmap.height / PIXELS_PER_DP, 1f),
    )

private fun openStripPicture(
    item: StripPicture,
    loaded: ImageBitmap?,
    callbacks: MarkdownCallbacks,
) {
    val link = item.link
    if (link != null) {
        callbacks.onOpenUrl(link)
        return
    }
    when (val picture = item.picture) {
        is HostPicture.OnHost -> callbacks.onOpenHostImage(picture.path)
        is HostPicture.OnWeb ->
            loaded?.let { callbacks.onOpenImage(it, item.label) } ?: callbacks.onOpenUrl(picture.url)
    }
}
