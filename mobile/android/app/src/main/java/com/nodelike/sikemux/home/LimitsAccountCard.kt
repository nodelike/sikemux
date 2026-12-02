package com.nodelike.sikemux.home

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.core.HarnessUsageGroup
import com.nodelike.sikemux.core.HostAccountUsage
import com.nodelike.sikemux.core.LimitWindowDisplay
import com.nodelike.sikemux.core.LimitsState
import com.nodelike.sikemux.core.ResetKind
import com.nodelike.sikemux.core.accountMarbleSeed
import com.nodelike.sikemux.core.formatAgeShort
import com.nodelike.sikemux.core.formatResetCountdown
import com.nodelike.sikemux.core.isUsageStale
import com.nodelike.sikemux.core.orderedWindows
import com.nodelike.sikemux.core.safeAccountName
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.InsetCard
import com.nodelike.sikemux.design.InsetDivider
import com.nodelike.sikemux.design.MarbleAvatar
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import java.util.Locale

@Composable
internal fun HarnessUsageBlock(
    group: HarnessUsageGroup,
    first: Boolean,
    state: LimitsState,
    nowMs: Long,
    armedResetKey: String?,
    onArmReset: (String?) -> Unit,
    onConfirmReset: (HostAccountUsage, ResetKind) -> Unit,
) {
    val singleAccount = group.accounts.size == 1
    val only = group.accounts.firstOrNull()
    val foldedLabel =
        if (singleAccount && only != null) {
            val safe = safeAccountName(only.account.label, group.provider, 0, 1)
            safe.takeUnless { it.equals(group.displayName, ignoreCase = true) }
        } else {
            null
        }
    val foldedTier =
        if (singleAccount && only != null) {
            only.account.usage?.tier?.takeIf(String::isNotBlank)
                ?: only.account.usage?.plan?.takeIf(String::isNotBlank)
        } else {
            null
        }

    val windowsByAccount =
        remember(group.accounts, nowMs) {
            group.accounts.map { orderedWindows(it.account, nowMs) }
        }
    val labelWidth =
        remember(windowsByAccount) {
            val maxLen = windowsByAccount.asSequence().flatten().maxOfOrNull { it.label.length } ?: 0
            when {
                maxLen > 11 -> 116.dp
                maxLen > 6 -> 72.dp
                else -> 52.dp
            }
        }
    val reserveCountdown =
        remember(windowsByAccount, nowMs) {
            windowsByAccount.any { windows ->
                windows.any { it.pastReset || formatResetCountdown(it.resetsAtMs, nowMs).isNotEmpty() }
            }
        }

    HarnessSectionHeader(
        provider = group.provider,
        displayName = group.displayName,
        subtitle = foldedLabel,
        tier = foldedTier,
        first = first,
    )

    InsetCard {
        group.accounts.forEachIndexed { index, item ->
            if (index > 0) {
                InsetDivider(insetStart = 14.dp)
            }
            AccountUsageSection(
                item = item,
                provider = group.provider,
                index = index,
                total = group.accounts.size,
                showHeader = !singleAccount,
                windows = windowsByAccount[index],
                labelWidth = labelWidth,
                reserveCountdown = reserveCountdown,
                state = state,
                nowMs = nowMs,
                armedResetKey = armedResetKey,
                onArmReset = onArmReset,
                onConfirmReset = { kind -> onConfirmReset(item, kind) },
            )
        }
    }
}

@Composable
private fun HarnessSectionHeader(
    provider: String,
    displayName: String,
    subtitle: String? = null,
    tier: String? = null,
    first: Boolean = false,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val pxHeight = with(LocalDensity.current) { 1f.toDp() }

    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(
                    start = 2.dp,
                    end = 2.dp,
                    top = if (first) 2.dp else 16.dp,
                    bottom = 8.dp,
                ),
    ) {
        HarnessBrandIcon(provider = provider)
        Text(
            text = displayName.uppercase(Locale.US),
            style = typography.ui(10.5f, FontWeight.SemiBold).copy(letterSpacing = 0.85.sp),
            color = palette.inkDim,
            maxLines = 1,
        )
        if (!subtitle.isNullOrBlank()) {
            Text(
                text = subtitle,
                style = typography.ui(11.5f, FontWeight.Medium),
                color = palette.tertiary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        Box(
            modifier =
                Modifier
                    .weight(1f)
                    .height(pxHeight)
                    .background(palette.border),
        )
        if (!tier.isNullOrBlank()) {
            TierBadge(text = tier)
        }
    }
}

@Composable
private fun HarnessBrandIcon(provider: String) {
    val palette = SikemuxTheme.palette
    val vector = PhoneIcons.agentMark(provider.lowercase(Locale.US))
    if (vector != null) {
        val tint = if (PhoneIcons.isMulticolor(vector.name)) null else palette.secondary
        BrandMark(vector = vector, size = 15.dp, tint = tint)
    } else {
        BrandMark(vector = PhoneIcons.Agent, size = 14.dp, tint = palette.secondary)
    }
}

@Composable
private fun AccountUsageSection(
    item: HostAccountUsage,
    provider: String,
    index: Int,
    total: Int,
    showHeader: Boolean,
    windows: List<LimitWindowDisplay>,
    labelWidth: Dp,
    reserveCountdown: Boolean,
    state: LimitsState,
    nowMs: Long,
    armedResetKey: String?,
    onArmReset: (String?) -> Unit,
    onConfirmReset: (ResetKind) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val account = item.account
    val stale = remember(account, nowMs) { isUsageStale(account, nowMs) }
    val tier =
        account.usage?.tier?.takeIf(String::isNotBlank)
            ?: account.usage?.plan?.takeIf(String::isNotBlank)

    Column(
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(horizontal = SikemuxSpace.s3h, vertical = SikemuxSpace.s3),
    ) {
        if (showHeader) {
            AccountHeaderRow(
                seed = accountMarbleSeed(account),
                place = index,
                displayName = safeAccountName(account.label, provider, index, total),
                tier = tier,
                isNext = account.next == true,
            )
        }

        when {
            !account.signedIn ->
                Text(
                    text = "Not signed in",
                    style = typography.meta,
                    color = palette.tertiary,
                )
            windows.isNotEmpty() -> {
                Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    windows.forEach { window ->
                        LimitWindowRow(
                            window = window,
                            labelWidth = labelWidth,
                            reserveCountdown = reserveCountdown,
                            stale = stale,
                            readAtMs = account.readAt,
                            nowMs = nowMs,
                        )
                    }
                }
                if (stale && account.readAt != null) {
                    Text(
                        text = "Last read ${formatAgeShort(account.readAt, nowMs)} ago",
                        style = typography.ui(11f),
                        color = palette.tertiary,
                        modifier = Modifier.padding(top = 4.dp),
                    )
                }
            }
            !account.usage?.unavailableReason.isNullOrBlank() ->
                Text(
                    text = account.usage?.unavailableReason.orEmpty(),
                    style = typography.meta,
                    color = palette.tertiary,
                )
            !account.problem.isNullOrBlank() ->
                Text(
                    text = account.problem.orEmpty(),
                    style = typography.meta,
                    color = palette.tertiary,
                )
            else ->
                Text(
                    text = "No active usage windows",
                    style = typography.meta,
                    color = palette.tertiary,
                )
        }

        val resets = account.usage?.resets
        if (resets != null && resets.kinds.isNotEmpty()) {
            ResetOfferStrip(
                core = item.core,
                launcher = account.launcher,
                resets = resets,
                canReset = item.canReset,
                resettingKey = state.resettingKey,
                feedback = state.feedback,
                armedKey = armedResetKey,
                onArm = onArmReset,
                onConfirm = onConfirmReset,
            )
        }
    }
}

@Composable
private fun AccountHeaderRow(
    seed: String,
    place: Int,
    displayName: String,
    tier: String?,
    isNext: Boolean,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography

    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().padding(bottom = SikemuxSpace.s2),
    ) {
        MarbleAvatar(seed = seed, place = place, size = 20.dp)
        Text(
            text = displayName,
            style = typography.ui(13.5f, FontWeight.SemiBold),
            color = palette.ink,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        if (isNext) {
            Box(
                modifier =
                    Modifier
                        .clip(RoundedCornerShape(SikemuxRadius.inlinePill))
                        .background(palette.accent.copy(alpha = 0.14f))
                        .padding(horizontal = 6.dp, vertical = 2.dp),
            ) {
                Text(
                    text = "Next",
                    style = typography.ui(10.5f, FontWeight.SemiBold),
                    color = palette.accent,
                    maxLines = 1,
                )
            }
        }
        if (!tier.isNullOrBlank()) {
            TierBadge(text = tier)
        }
    }
}

@Composable
private fun TierBadge(text: String) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Box(
        modifier =
            Modifier
                .clip(RoundedCornerShape(SikemuxRadius.inlinePill))
                .background(palette.active)
                .border(1.dp, palette.border, RoundedCornerShape(SikemuxRadius.inlinePill))
                .padding(horizontal = 6.dp, vertical = 2.dp),
    ) {
        Text(
            text = text,
            style = typography.ui(10.5f, FontWeight.Medium),
            color = palette.secondary,
            maxLines = 1,
        )
    }
}
