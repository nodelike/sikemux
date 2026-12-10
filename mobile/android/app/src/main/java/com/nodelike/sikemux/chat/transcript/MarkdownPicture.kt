package com.nodelike.sikemux.chat.transcript

import androidx.compose.foundation.Image
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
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
private val PICTURE_MAX_HEIGHT = 420.dp
private val PICTURE_LOADING_HEIGHT = 180.dp

private sealed interface ProsePiece {
    data class Words(val nodes: List<MdNode>, val skipFindChars: Int) : ProsePiece

    data class Picture(val img: MdElement.Img, val picture: HostPicture) : ProsePiece
}

/** A paragraph whose pictures are drawn where they sit, between the runs of text around them. */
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
    val pieces = remember(nodes, pictures != null) { if (pictures != null) prosePieces(nodes) else null }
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
                is ProsePiece.Picture -> MarkdownPictureView(piece.img, piece.picture, pictures, callbacks)
            }
        }
    }
}

private fun pictureIn(node: MdNode): Pair<MdElement.Img, HostPicture>? {
    val img =
        when (val el = (node as? MdNode.Element)?.value) {
            is MdElement.Img -> el
            is MdElement.A -> el.c.singleOrNull()?.let { (it as? MdNode.Element)?.value as? MdElement.Img }
            else -> null
        } ?: return null
    val src = img.dark ?: img.src
    val web = HostFileRules.openableUrl(src)?.takeIf { it.startsWith("http", ignoreCase = true) }
    val picture = web?.let(HostPicture::OnWeb) ?: HostFileRules.imagePath(src)?.let(HostPicture::OnHost)
    return picture?.let { img to it }
}

/** Splits a paragraph at its pictures, or null when it has none; the blank runs between pictures are dropped. */
private fun prosePieces(nodes: List<MdNode>): List<ProsePiece>? {
    val found = nodes.map(::pictureIn)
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
            pieces.add(ProsePiece.Picture(hit.first, hit.second))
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
private fun MarkdownPictureView(
    img: MdElement.Img,
    picture: HostPicture,
    pictures: MarkdownPictures,
    callbacks: MarkdownCallbacks,
) {
    val name =
        img.alt.ifBlank {
            when (picture) {
                is HostPicture.OnHost -> picture.path.substringAfterLast('/')
                is HostPicture.OnWeb -> picture.url.substringAfterLast('/').substringBefore('?')
            }
        }
    var image by remember(pictures, picture) {
        mutableStateOf(pictures.files.cachedPicture(pictures.core, picture, PICTURE_EDGE_PX))
    }
    var failed by remember(pictures, picture) { mutableStateOf(false) }
    LaunchedEffect(pictures, picture) {
        if (image == null) {
            image = pictures.files.readPicture(pictures.core, picture, PICTURE_EDGE_PX)
            failed = image == null
        }
    }
    val open = {
        when (picture) {
            is HostPicture.OnHost -> callbacks.onOpenHostImage(picture.path)
            is HostPicture.OnWeb -> image?.let { callbacks.onOpenImage(it, name) } ?: callbacks.onOpenUrl(picture.url)
        }
    }
    val shown = image
    when {
        shown != null -> PictureFrame(shown, name, open)
        failed -> ResourceChipView(name = name, isImage = true, modifier = Modifier.clickable(onClick = open))
        else ->
            ShimmerBlock(
                cornerRadius = SikemuxRadius.row,
                modifier = Modifier.fillMaxWidth().height(PICTURE_LOADING_HEIGHT),
            )
    }
}

@Composable
private fun PictureFrame(
    image: ImageBitmap,
    name: String,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxRadius.row)
    BoxWithConstraints(contentAlignment = Alignment.Center, modifier = Modifier.fillMaxWidth()) {
        val aspect = image.width.coerceAtLeast(1).toFloat() / image.height.coerceAtLeast(1)
        var width = minOf((image.width / PIXELS_PER_DP).dp, maxWidth)
        if (width / aspect > PICTURE_MAX_HEIGHT) width = PICTURE_MAX_HEIGHT * aspect
        Image(
            bitmap = image,
            contentDescription = name,
            contentScale = ContentScale.Fit,
            modifier =
                Modifier
                    .size(width, width / aspect)
                    .clip(shape)
                    .border(1.dp, palette.border, shape)
                    .clickable(onClickLabel = "Open $name", onClick = onClick),
        )
    }
}
