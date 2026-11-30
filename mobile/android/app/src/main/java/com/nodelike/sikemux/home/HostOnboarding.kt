package com.nodelike.sikemux.home

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.AccountHostDescriptor
import com.nodelike.sikemux.core.HostJoinState
import com.nodelike.sikemux.core.HostJoins
import com.nodelike.sikemux.core.HostKind
import com.nodelike.sikemux.core.label
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxChip
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.WorkingSquares
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.delay

private const val DOWNLOAD_URL = "https://sikemux.com/phone?utm_source=android-app&utm_medium=share"

@Composable
fun AccountHostCard(
    host: AccountHostInfo,
    hostJoins: HostJoins?,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current
    val joinStates by (hostJoins?.states?.collectAsState() ?: remember { mutableStateOf(emptyMap()) })
    val join = joinStates[host.key]
    val failure = (join as? HostJoinState.Stopped)?.failure
    val sinceMs = (join as? HostJoinState.Joining)?.sinceMs
    var nowMs by remember { mutableLongStateOf(System.currentTimeMillis()) }

    LaunchedEffect(sinceMs) {
        if (sinceMs == null) return@LaunchedEffect
        val waitMs = (sinceMs + HostJoins.ASKING_AFTER_MS - System.currentTimeMillis()).coerceAtLeast(0L)
        if (waitMs > 0L) delay(waitMs)
        nowMs = System.currentTimeMillis()
    }

    val asking = sinceMs != null && nowMs - sinceMs >= HostJoins.ASKING_AFTER_MS
    val channel = host.channel?.label()
    val statusLine =
        failure?.title ?: if (asking) "Waiting for ${host.name} to allow this phone" else "Connecting…"
    val metaLine = if (channel != null) "$channel · $statusLine" else statusLine
    val shape = RoundedCornerShape(16.dp)

    Column(
        modifier =
            modifier
                .fillMaxWidth()
                .clip(shape)
                .background(if (failure != null) Color.Transparent else palette.raised)
                .border(1.dp, palette.border, shape),
    ) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3h),
            verticalAlignment = Alignment.CenterVertically,
            modifier =
                Modifier
                    .fillMaxWidth()
                    .padding(
                        start = SikemuxSpace.s4,
                        end = SikemuxSpace.s3h,
                        top = SikemuxSpace.s3h,
                        bottom = SikemuxSpace.s3h,
                    ),
        ) {
            Box(contentAlignment = Alignment.Center, modifier = Modifier.size(34.dp)) {
                DeviceKindIcon(
                    kind = HostKind.Laptop,
                    size = 22.dp,
                    tint = if (failure != null) palette.tertiary else palette.ink,
                )
                Box(
                    modifier =
                        Modifier
                            .align(Alignment.BottomEnd)
                            .size(10.dp)
                            .clip(CircleShape)
                            .background(if (failure != null) palette.ground else palette.live)
                            .border(2.dp, if (failure != null) palette.rest else palette.raised, CircleShape),
                )
            }
            Column(modifier = Modifier.weight(1f)) {
                Text(
                    text = host.name,
                    style = typography.heading,
                    color = if (failure != null) palette.tertiary else palette.ink,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    text = metaLine,
                    style = typography.meta,
                    color = palette.tertiary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            if (failure != null) {
                SikemuxChip(
                    title = "Try again",
                    onClick = {
                        haptics.tabSwitch()
                        hostJoins?.retry(AccountHostDescriptor(key = host.key, name = host.name))
                    },
                )
            } else {
                WorkingSquares()
            }
        }
        if (failure != null) {
            Text(
                text = failure.detail,
                style = typography.meta,
                color = palette.tertiary,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.padding(start = 64.dp, end = SikemuxSpace.s3h, bottom = SikemuxSpace.s3h),
            )
        }
    }
}

@Composable
fun HostSlot(
    modifier: Modifier = Modifier,
    onDismiss: (() -> Unit)? = null,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val borderColor = palette.borderStrong

    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            modifier
                .fillMaxWidth()
                .drawBehind {
                    val stroke =
                        Stroke(
                            width = 1.5.dp.toPx(),
                            pathEffect = PathEffect.dashPathEffect(floatArrayOf(12f, 10f), 0f),
                        )
                    drawRoundRect(
                        color = borderColor,
                        cornerRadius = CornerRadius(SikemuxRadius.row.toPx(), SikemuxRadius.row.toPx()),
                        style = stroke,
                    )
                }
                .padding(SikemuxSpace.s3h),
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier =
                Modifier
                    .size(40.dp)
                    .clip(RoundedCornerShape(SikemuxRadius.control))
                    .background(palette.active),
        ) {
            DeviceKindIcon(kind = HostKind.Laptop, size = 22.dp, tint = palette.tertiary)
        }
        Column(modifier = Modifier.weight(1f)) {
            Text(text = "Your host goes here", style = typography.row, color = palette.secondary, maxLines = 1)
            Row(
                horizontalArrangement = Arrangement.spacedBy(7.dp),
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.padding(top = 3.dp),
            ) {
                WorkingSquares()
                Text(text = "Watching the account", style = typography.ui(12.5f), color = palette.tertiary)
            }
        }
        if (onDismiss != null) {
            IconActionButton(onClick = onDismiss, contentDescription = "Stop adding a host", tint = palette.tertiary) {
                BrandMark(vector = PhoneIcons.Close, size = 16.dp, tint = palette.tertiary)
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun BringItIn(
    modifier: Modifier = Modifier,
    accountLabel: String? = null,
    onCode: (() -> Unit)? = null,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val context = LocalContext.current
    val haptics = LocalHaptics.current
    var copied by remember { mutableStateOf(false) }

    LaunchedEffect(copied) {
        if (copied) {
            delay(2_000L)
            copied = false
        }
    }

    val safeAccount = accountLabel?.takeIf { it.isNotBlank() && !it.contains("@") } ?: "this account"
    val shape = RoundedCornerShape(SikemuxRadius.card)
    Column(
        modifier =
            modifier
                .fillMaxWidth()
                .clip(shape)
                .background(palette.raised)
                .border(1.dp, palette.border, shape)
                .padding(SikemuxSpace.s4),
    ) {
        Text(text = "Bring it in", style = typography.ui(15f, FontWeight.SemiBold), color = palette.ink)
        Column(verticalArrangement = Arrangement.spacedBy(9.dp), modifier = Modifier.padding(top = SikemuxSpace.s2h)) {
            OnboardingStep(number = 1, prefix = "Get Sikemux from ", strong = "sikemux.com")
            OnboardingStep(number = 2, prefix = "Sign in with ", strong = safeAccount)
            OnboardingStep(number = 3, prefix = "It shows up here and connects by itself", strong = null)
        }
        FlowRow(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
            verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
            modifier = Modifier.padding(top = SikemuxSpace.s3h),
        ) {
            SikemuxChip(
                title = "Send me the link",
                primary = true,
                onClick = {
                    haptics.tabSwitch()
                    shareDownloadLink(context)
                },
            )
            SikemuxChip(
                title = if (copied) "Copied" else "Copy link",
                onClick = {
                    haptics.copy()
                    copyDownloadLink(context)
                    copied = true
                },
            )
            if (onCode != null) {
                SikemuxChip(
                    title = "Have a code?",
                    onClick = {
                        haptics.tabSwitch()
                        onCode()
                    },
                )
            }
        }
    }
}

@Composable
private fun OnboardingStep(
    number: Int,
    prefix: String,
    strong: String?,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h), verticalAlignment = Alignment.Top) {
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier.size(20.dp).clip(CircleShape).background(palette.active),
        ) {
            Text(text = number.toString(), style = typography.ui(11.5f, FontWeight.SemiBold), color = palette.ink)
        }
        Text(
            text =
                buildAnnotatedString {
                    append(prefix)
                    if (strong != null) {
                        withStyle(SpanStyle(color = palette.ink, fontWeight = FontWeight.SemiBold)) {
                            append(strong)
                        }
                    }
                },
            style = typography.ui(14f),
            color = palette.secondary,
            modifier = Modifier.weight(1f),
        )
    }
}

private fun shareDownloadLink(context: Context) {
    val intent =
        Intent(Intent.ACTION_SEND).apply {
            type = "text/plain"
            putExtra(Intent.EXTRA_TEXT, DOWNLOAD_URL)
        }
    runCatching { context.startActivity(Intent.createChooser(intent, "Send Sikemux link")) }
}

private fun copyDownloadLink(context: Context) {
    val manager = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager ?: return
    manager.setPrimaryClip(ClipData.newPlainText("Sikemux", DOWNLOAD_URL))
}
