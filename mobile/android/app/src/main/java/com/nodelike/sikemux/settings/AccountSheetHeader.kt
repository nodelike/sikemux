package com.nodelike.sikemux.settings

import android.content.ClipData
import android.content.ClipboardManager
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.auth.AccountProfile
import com.nodelike.sikemux.auth.Registration
import com.nodelike.sikemux.design.AccountAvatar
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.BrandMarks
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxChip
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.delay

@Composable
internal fun AccountProfileHeader(
    profile: AccountProfile,
    phone: ThisPhone?,
    registration: Registration,
    onRetryRegistration: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val providerIcon = providerBrandVector(profile.providerName)

    Column(
        verticalArrangement = Arrangement.spacedBy(10.dp),
        modifier = Modifier.fillMaxWidth().padding(start = 2.dp, end = 2.dp, top = 2.dp, bottom = 12.dp),
    ) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.fillMaxWidth(),
        ) {
            AccountAvatar(name = profile.name, imageUrl = profile.imageUrl, size = 44.dp)
            Column(
                verticalArrangement = Arrangement.spacedBy(2.dp),
                modifier = Modifier.weight(1f),
            ) {
                Text(
                    text = profile.name ?: "Your account",
                    style = typography.ui(16f, FontWeight.SemiBold).copy(letterSpacing = (-0.3).sp),
                    color = palette.ink,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Row(
                    horizontalArrangement = Arrangement.spacedBy(5.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (providerIcon != null) {
                        BrandMark(vector = providerIcon, size = 12.dp, tint = palette.tertiary)
                    }
                    Text(
                        text = profile.providerName?.let { "Signed in with $it" } ?: "Signed in with email",
                        style = typography.ui(12f),
                        color = palette.tertiary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }

        DeviceChip(phone = phone)

        val failed = registration as? Registration.Failed
        if (failed != null) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.fillMaxWidth().padding(horizontal = 2.dp),
            ) {
                Text(
                    text = "Not on your account yet: ${failed.problem}",
                    style = typography.ui(12f),
                    color = palette.danger,
                    modifier = Modifier.weight(1f),
                )
                SikemuxChip(
                    title = "Try again",
                    onClick = onRetryRegistration,
                    busy = failed.retrying,
                )
            }
        }
    }
}

@Composable
private fun DeviceChip(phone: ThisPhone?) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val context = LocalContext.current
    val engine = LocalHaptics.current
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    var copyTick by remember { mutableIntStateOf(0) }
    var copied by remember { mutableStateOf(false) }

    LaunchedEffect(copyTick) {
        if (copyTick == 0) return@LaunchedEffect
        copied = true
        delay(COPY_CONFIRM_MS)
        copied = false
    }

    val shape = RoundedCornerShape(8.dp)
    val canCopy = phone != null

    Row(
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .clip(shape)
                .background(if (pressed && canCopy) palette.active else palette.sunken)
                .border(1.dp, if (copied) palette.borderStrong else palette.border, shape)
                .clickable(
                    enabled = canCopy,
                    role = Role.Button,
                    interactionSource = interaction,
                    indication = null,
                    onClick = {
                        val target = phone ?: return@clickable
                        val clipboard = context.getSystemService(ClipboardManager::class.java)
                        clipboard?.setPrimaryClip(ClipData.newPlainText("Device ID", target.deviceId))
                        engine.copy()
                        copyTick += 1
                    },
                )
                .padding(horizontal = 9.dp, vertical = 5.dp),
    ) {
        BrandMark(PhoneIcons.Phone, size = 13.dp, tint = palette.secondary)
        Text(
            text = phone?.name ?: "This phone",
            style = typography.ui(12f, FontWeight.Medium),
            color = palette.secondary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f, fill = false),
        )
        if (phone != null) {
            Text(text = "·", style = typography.ui(12f), color = palette.tertiary)
            Text(
                text = if (copied) "Copied" else phone.shortKey,
                style = if (copied) typography.ui(11.5f, FontWeight.Medium) else typography.mono(11f),
                color = if (copied) palette.live else palette.tertiary,
                maxLines = 1,
            )
            BrandMark(
                vector = if (copied) PhoneIcons.Check else PhoneIcons.Copy,
                size = 12.dp,
                tint = if (copied) palette.live else palette.inkFaint,
            )
        }
    }
}

private fun providerBrandVector(providerName: String?): ImageVector? =
    when (providerName?.lowercase()) {
        "google" -> BrandMarks.google
        "github" -> BrandMarks.github
        "apple" -> BrandMarks.apple
        "microsoft" -> BrandMarks.microsoft
        else -> null
    }

private const val COPY_CONFIRM_MS = 1_500L
