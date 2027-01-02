package com.nodelike.sikemux.chat.transcript

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.detectTransformGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.DialogBarIcons
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxMotion
import com.nodelike.sikemux.design.SikemuxPalette
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import kotlin.math.abs

@Composable
fun ImageViewerDialog(
    picture: ViewerPicture,
    onDismiss: () -> Unit,
    onSave: ((ImageBitmap, String) -> Unit)? = null,
    onShare: ((ImageBitmap, String) -> Unit)? = null,
) {
    // The viewer is near black in every theme.
    val palette = SikemuxTheme.palette.takeUnless { it.isLight } ?: SikemuxPalette.Standard
    val typography = SikemuxTheme.typography
    val reduced = SikemuxTheme.reducedMotion
    var scale by remember(picture.id) { mutableFloatStateOf(1f) }
    var offset by remember(picture.id) { mutableStateOf(Offset.Zero) }
    var dismissDragY by remember(picture.id) { mutableFloatStateOf(0f) }

    val animatedScale by animateFloatAsState(
        targetValue = scale,
        animationSpec = SikemuxMotion.snappy(reduced),
        label = "viewerScale",
    )

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false),
    ) {
        DialogBarIcons(isLight = false)
        Box(
            modifier =
                Modifier
                    .fillMaxSize()
                    .background(Color.Black.copy(alpha = (0.94f - abs(dismissDragY) / 900f).coerceIn(0.45f, 0.94f))),
        ) {
            val bitmap = picture.image
            when {
                bitmap != null ->
                    Image(
                        bitmap = bitmap,
                        contentDescription = picture.name,
                        contentScale = ContentScale.Fit,
                        modifier =
                            Modifier
                                .fillMaxSize()
                                .pointerInput(picture.id) {
                                    detectTapGestures(
                                        onDoubleTap = {
                                            Haptics.tabSwitch()
                                            if (scale > 1.05f) {
                                                scale = 1f
                                                offset = Offset.Zero
                                            } else {
                                                scale = 2.5f
                                            }
                                        },
                                    )
                                }
                                .pointerInput(picture.id) {
                                    detectTransformGestures { _, pan, zoom, _ ->
                                        val nextScale = (scale * zoom).coerceIn(1f, 5f)
                                        scale = nextScale
                                        if (nextScale > 1.02f) {
                                            dismissDragY = 0f
                                            offset = Offset(offset.x + pan.x, offset.y + pan.y)
                                        } else {
                                            offset = Offset.Zero
                                            dismissDragY += pan.y
                                            if (abs(dismissDragY) > 180f) {
                                                Haptics.swipeThreshold()
                                                onDismiss()
                                            }
                                        }
                                    }
                                }
                                .graphicsLayer {
                                    scaleX = animatedScale
                                    scaleY = animatedScale
                                    translationX = offset.x
                                    translationY = offset.y + dismissDragY
                                },
                    )
                picture.problem == null ->
                    CircularProgressIndicator(
                        color = palette.ink,
                        strokeWidth = 2.dp,
                        modifier = Modifier.align(Alignment.Center).size(28.dp),
                    )
            }

            Row(
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                verticalAlignment = Alignment.CenterVertically,
                modifier =
                    Modifier
                        .align(Alignment.TopCenter)
                        .fillMaxWidth()
                        .statusBarsPadding()
                        .padding(horizontal = 16.dp, vertical = 10.dp),
            ) {
                ViewerControlButton(
                    icon = PhoneIcons.Close,
                    contentDescription = "Close",
                    onClick = onDismiss,
                )
                Text(
                    text = picture.name,
                    style = typography.mono(12f),
                    color = palette.inkDim,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    textAlign = TextAlign.Center,
                    modifier = Modifier.weight(1f),
                )
                if (onShare != null) {
                    ViewerControlButton(
                        icon = PhoneIcons.Share,
                        contentDescription = "Share ${picture.name}",
                        enabled = bitmap != null,
                        onClick = {
                            if (bitmap != null) {
                                Haptics.copy()
                                onShare(bitmap, picture.name)
                            }
                        },
                    )
                }
                if (onSave != null) {
                    ViewerControlButton(
                        icon = PhoneIcons.Download,
                        contentDescription = "Save ${picture.name}",
                        enabled = bitmap != null,
                        onClick = {
                            if (bitmap != null) {
                                Haptics.copy()
                                onSave(bitmap, picture.name)
                            }
                        },
                    )
                }
            }

            picture.problem?.let { err ->
                Text(
                    text = err,
                    style = typography.ui(13f),
                    color = palette.danger,
                    textAlign = TextAlign.Center,
                    modifier =
                        Modifier
                            .align(Alignment.BottomCenter)
                            .fillMaxWidth()
                            .navigationBarsPadding()
                            .padding(horizontal = 20.dp, vertical = 24.dp),
                )
            }
        }
    }
}

@Composable
private fun ViewerControlButton(
    icon: ImageVector,
    contentDescription: String,
    enabled: Boolean = true,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxRadius.control)
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            Modifier
                .size(36.dp)
                .alpha(if (enabled) 1f else 0.45f)
                .clip(shape)
                .background(palette.raised)
                .border(1.dp, palette.border, shape)
                .clickable(enabled = enabled, onClick = onClick),
    ) {
        BrandMark(vector = icon, size = 16.dp, tint = palette.ink, contentDescription = contentDescription)
    }
}
