package com.nodelike.sikemux.chat.composer

import android.text.format.DateUtils
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.CatalogAgent
import com.nodelike.sikemux.core.ChatFailure
import com.nodelike.sikemux.core.ConfigPicker
import com.nodelike.sikemux.core.ContextUsage
import com.nodelike.sikemux.core.ExpiredCache
import com.nodelike.sikemux.core.FailureKind
import com.nodelike.sikemux.core.UsageCost
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SegmentedTrack
import com.nodelike.sikemux.design.SikemuxPalette
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSwitch
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.TrackOption
import com.nodelike.sikemux.design.TrackOptions
import com.nodelike.sikemux.design.parsePaletteColor
import java.text.NumberFormat
import java.util.Currency
import java.util.Locale
import kotlin.math.roundToInt

// The agent's own mark in its brand colours, else the generic agent glyph.
@Composable
fun AgentMark(
    provider: String,
    modifier: Modifier = Modifier,
    size: Dp = 16.dp,
) {
    val mark = PhoneIcons.agentMark(provider)
    Icon(
        mark ?: PhoneIcons.Agent,
        contentDescription = null,
        tint = if (mark != null) Color.Unspecified else SikemuxTheme.palette.secondary,
        modifier = modifier.size(size),
    )
}

// How much of the context window is used, from 0 to 1, and the Mac's colour for it: the agent's own, then warm from
// 70%, then hot from 90%.
object ContextFill {
    // Where the agent compacts, else its whole window.
    fun limit(usage: ContextUsage): Double = usage.compactAt ?: usage.size

    fun share(usage: ContextUsage): Float =
        if (limit(usage) > 0) {
            (usage.used / limit(usage)).toFloat().coerceIn(
                0f,
                1f,
            )
        } else {
            0f
        }

    // `brand` is the agent's colour when the app can read how much of its plan is used.
    fun color(
        usage: ContextUsage,
        brand: Color?,
        palette: SikemuxPalette,
    ): Color {
        val share = share(usage)
        return when {
            share >= 0.9f -> palette.danger
            share >= 0.7f -> palette.warn
            else -> brand ?: palette.accent
        }
    }

    fun money(cost: UsageCost): String =
        try {
            NumberFormat.getCurrencyInstance(Locale.ENGLISH).apply {
                currency = Currency.getInstance(cost.currency)
                minimumFractionDigits = 0
                maximumFractionDigits = 2
            }.format(cost.amount)
        } catch (_: IllegalArgumentException) {
            "${"%.2f".format(Locale.ENGLISH, cost.amount)} ${cost.currency}"
        }

    // Counts as "950", "12.5K" or "1.2M".
    fun tokens(count: Double): String {
        val units = listOf(1e12 to "T", 1e9 to "B", 1e6 to "M", 1e3 to "K")
        val (scale, unit) = units.firstOrNull { count >= it.first } ?: return count.roundToInt().toString()
        val shown = (count / scale * 10).roundToInt() / 10.0
        return (if (shown % 1.0 == 0.0) shown.toLong().toString() else shown.toString()) + unit
    }
}

// What a host's catalog says of its agents, as the composer's controls name and colour them.
object AgentLooks {
    fun label(
        catalog: List<CatalogAgent>,
        type: String,
    ): String = catalog.firstOrNull { it.type == type }?.label ?: type

    fun brand(
        catalog: List<CatalogAgent>,
        type: String,
    ): Color? = catalog.firstOrNull { it.type == type }?.brand?.let(::parsePaletteColor)

    // The colour the context ring takes: the agent's own when its plan's use can be read.
    fun ringBrand(
        catalog: List<CatalogAgent>,
        type: String,
    ): Color? = catalog.firstOrNull { it.type == type && it.usage }?.brand?.let(::parsePaletteColor)

    fun makerBrand(
        catalog: List<CatalogAgent>,
        maker: String,
    ): Color? = catalog.firstOrNull { it.maker.equals(maker, ignoreCase = true) }?.brand?.let(::parsePaletteColor)
}

private val makerMarks =
    mapOf(
        "anthropic" to PhoneIcons.Anthropic,
        "google" to PhoneIcons.Gemini,
        "openai" to PhoneIcons.Openai,
        "xai" to PhoneIcons.Xai,
    )

// The mark of the company that made a model, in the colour of the agent it makes, else the mark of the agent.
@Composable
internal fun MakerMark(
    maker: String?,
    provider: String,
    catalog: List<CatalogAgent>,
    size: Dp,
) {
    val mark = maker?.let { makerMarks[it.lowercase()] }
    if (maker == null || mark == null) return AgentMark(provider, size = size)
    val tint =
        if (mark == PhoneIcons.Gemini) {
            Color.Unspecified
        } else {
            AgentLooks.makerBrand(catalog, maker)
                ?: AgentLooks.brand(catalog, provider)
                ?: SikemuxTheme.palette.secondary
        }
    Icon(mark, contentDescription = null, tint = tint, modifier = Modifier.size(size))
}

@Composable
internal fun ConfigFooter(
    hasBody: Boolean,
    brand: Color?,
    model: ConfigPicker?,
    usage: ContextUsage?,
    effort: ConfigPicker?,
    speed: ConfigPicker?,
    onPick: (ConfigPicker, String) -> Unit,
) {
    if (hasBody) Hairline()
    if (usage != null) UsageSection(usage, brand)
    if (effort != null) EffortSection(model, effort, onPick)
    if (speed != null) SpeedSection(speed, onPick)
}

@Composable
internal fun UsageSection(
    usage: ContextUsage,
    brand: Color?,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val share = ContextFill.share(usage)
    val tokens = ContextFill::tokens
    Column(Modifier.padding(top = 12.dp, start = 6.dp, end = 6.dp)) {
        Row {
            Text(
                if (usage.compactAt == null) "Context" else "Until compaction",
                style = typography.label,
                color = palette.tertiary,
                modifier = Modifier.weight(1f),
            )
            Text(
                "${(share * 100).roundToInt()}% · ${tokens(usage.used)} of ${tokens(ContextFill.limit(usage))}",
                style = typography.mono(12f),
                color = palette.tertiary,
            )
        }
        Box(Modifier.padding(top = 6.dp).fillMaxWidth().height(4.dp).clip(CircleShape).background(palette.border)) {
            Box(
                Modifier.fillMaxWidth(
                    share,
                ).heightIn(min = 4.dp).clip(CircleShape).background(ContextFill.color(usage, brand, palette)),
            )
        }
        if (usage.compactAt != null || usage.cost != null) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.fillMaxWidth().padding(top = 6.dp),
            ) {
                if (usage.compactAt != null) {
                    Text(
                        "Model window ${tokens(usage.size)}",
                        style = typography.ui(12f),
                        color = palette.inkDim,
                        modifier = Modifier.weight(1f),
                    )
                }
                usage.cost?.let {
                    Text(
                        "Session cost ${ContextFill.money(it)}",
                        style = typography.ui(12f),
                        color = palette.tertiary,
                    )
                }
            }
        }
    }
}

@Composable
internal fun EffortSection(
    model: ConfigPicker?,
    effort: ConfigPicker,
    onPick: (ConfigPicker, String) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val modelName =
        model?.let {
                picker ->
            picker.choices.firstOrNull { it.value == picker.current }?.label ?: picker.current.ifEmpty { null }
        }
    Row(
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.padding(top = 14.dp, bottom = 8.dp, start = 6.dp, end = 6.dp),
    ) {
        Icon(PhoneIcons.Gauge, contentDescription = null, tint = palette.tertiary, modifier = Modifier.size(13.dp))
        Text("Effort", style = typography.label, color = palette.tertiary, modifier = Modifier.weight(1f))
        if (modelName != null) Text(modelName, style = typography.ui(12f), color = palette.tertiary, maxLines = 1)
    }
    val shape = RoundedCornerShape(SikemuxRadius.card)
    val steps = effort.choices.size
    Row(
        horizontalArrangement = Arrangement.spacedBy(3.dp),
        modifier =
            Modifier.fillMaxWidth().clip(
                shape,
            ).background(palette.raised).border(1.dp, palette.border, shape).padding(3.dp),
    ) {
        effort.choices.forEachIndexed { at, choice ->
            val on = choice.value == effort.current
            Column(
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(6.dp),
                modifier =
                    Modifier
                        .weight(1f)
                        .clip(RoundedCornerShape(9.dp))
                        .background(if (on) palette.active else Color.Transparent)
                        .clickable(role = Role.Button) { onPick(effort, choice.value) }
                        .padding(vertical = 9.dp),
            ) {
                Strength(lit = ((at + 1) * 5 + steps - 1) / steps)
                Text(
                    choice.label,
                    style = typography.ui(12f),
                    color = if (on) palette.ink else palette.secondary,
                    maxLines = 1,
                )
            }
        }
    }
}

// Five bars rising left to right, `lit` of them in the accent.
@Composable
private fun Strength(lit: Int) {
    val palette = SikemuxTheme.palette
    Row(
        horizontalArrangement = Arrangement.spacedBy(1.5.dp),
        verticalAlignment = Alignment.Bottom,
        modifier = Modifier.height(11.dp),
    ) {
        repeat(5) { bar ->
            Box(
                Modifier
                    .size(width = 2.5.dp, height = (3 + 2 * bar).dp)
                    .clip(RoundedCornerShape(1.dp))
                    .background(if (bar < lit) palette.accent else palette.borderStrong),
            )
        }
    }
}

@Composable
internal fun UnreadNotice(
    unread: ChatFailure,
    name: String,
    hostName: String,
) {
    val words =
        when {
            unread.kind == FailureKind.SIGN_IN ->
                "$name isn't signed in on $hostName. Sign in there, then its models show here."
            unread.details != null -> "Couldn't ask $name for its models: ${unread.details}"
            else -> "Couldn't ask $name for its models."
        }
    Text(
        words,
        style = SikemuxTheme.typography.ui(13f),
        color = SikemuxTheme.palette.secondary,
        modifier = Modifier.padding(start = 4.dp, end = 4.dp, bottom = 12.dp),
    )
}

@Composable
internal fun SpeedSection(
    speed: ConfigPicker,
    onPick: (ConfigPicker, String) -> Unit,
) {
    Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.padding(top = 14.dp, start = 6.dp)) {
        Text(
            "Speed",
            style = SikemuxTheme.typography.label,
            color = SikemuxTheme.palette.tertiary,
            modifier = Modifier.weight(1f),
        )
        SegmentedTrack(
            options = TrackOptions(speed.choices.map { TrackOption(it.value, it.label) }),
            selectedValue = speed.current,
            onSelect = { onPick(speed, it) },
            modifier = Modifier.widthIn(max = 200.dp),
        )
    }
}

@Composable
internal fun ExpiredSection(
    expired: ExpiredCache,
    onSummarise: (Boolean) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val ago = DateUtils.getRelativeTimeSpanString(expired.at, System.currentTimeMillis(), DateUtils.MINUTE_IN_MILLIS)
    Column(Modifier.padding(top = 18.dp, start = 4.dp, end = 4.dp)) {
        HorizontalDivider(color = palette.border, thickness = 0.5.dp)
        Text(
            "Cache expired $ago · your next message re-reads all ${ContextFill.tokens(
                expired.tokens.toDouble(),
            )} tokens",
            style = typography.ui(12.5f),
            color = palette.secondary,
            modifier = Modifier.padding(top = 16.dp),
        )
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.padding(top = 8.dp).heightIn(min = 48.dp),
        ) {
            Text(
                "Summarise the chat before your next message",
                style = typography.ui(15f, FontWeight.Medium),
                color = palette.ink,
                modifier = Modifier.weight(1f),
            )
            SikemuxSwitch(checked = expired.summarise, onCheckedChange = onSummarise)
        }
    }
}
