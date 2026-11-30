package com.nodelike.sikemux.chat.composer

import android.text.format.DateUtils
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.CatalogAgent
import com.nodelike.sikemux.core.ChatFailure
import com.nodelike.sikemux.core.ConfigChoice
import com.nodelike.sikemux.core.ConfigPicker
import com.nodelike.sikemux.core.ContextUsage
import com.nodelike.sikemux.core.ExpiredCache
import com.nodelike.sikemux.core.FailureKind
import com.nodelike.sikemux.core.RecentModel
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SectionLabel
import com.nodelike.sikemux.design.SegmentedTrack
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxSwitch
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.TrackOption
import com.nodelike.sikemux.design.TrackOptions
import com.nodelike.sikemux.haptics.LocalHaptics

// The chat's agent, model, effort and speed, picked as the agent offers them, and how full its context is. Laid out
// as the Mac's model menu: the agents across the top, the agent's models under a search, then the effort.
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ConfigSheet(
    provider: String,
    catalog: List<CatalogAgent>,
    model: ConfigPicker?,
    effort: ConfigPicker?,
    speed: ConfigPicker?,
    onPick: (ConfigPicker, String) -> Unit,
    onDismissRequest: () -> Unit,
    agents: List<String> = emptyList(),
    onAgent: (String) -> Unit = {},
    usage: ContextUsage? = null,
    unread: ChatFailure? = null,
    hostName: String = "",
    expiredCache: ExpiredCache? = null,
    onSummarise: (Boolean) -> Unit = {},
    recent: List<RecentModel> = emptyList(),
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val name = AgentLooks.label(catalog, provider)
    var query by rememberSaveable { mutableStateOf("") }
    val typed = query.trim().lowercase()
    val pick: (ConfigPicker, String) -> Unit = { picker, value ->
        haptics.select()
        onPick(picker, value)
    }
    SikemuxSheet(onDismissRequest = onDismissRequest) {
        Column(Modifier.verticalScroll(rememberScrollState())) {
            AgentStrip(provider, name, agents, catalog, onAgent)
            if (unread != null) {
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
                    color = palette.secondary,
                    modifier = Modifier.padding(start = 4.dp, end = 4.dp, bottom = 12.dp),
                )
            }
            if (model != null) {
                SearchField(query, "Search $name's models…") { query = it }
                val rows = ModelRows(provider, catalog, model, pick)
                if (typed.isEmpty()) rows.Recent(recent)
                rows.Models(typed, catalog.firstOrNull { it.type == provider }?.maker ?: name)
            }
            if (typed.isEmpty()) {
                if (effort != null && effort.choices.isNotEmpty()) EffortSection(model, effort, pick)
                if (speed != null && speed.choices.size > 1) SpeedSection(speed, pick)
                if (usage != null) UsageSection(usage, AgentLooks.ringBrand(catalog, provider))
                if (expiredCache != null) ExpiredSection(expiredCache, onSummarise)
            }
        }
    }
}

@Composable
private fun AgentStrip(
    provider: String,
    name: String,
    agents: List<String>,
    catalog: List<CatalogAgent>,
    onAgent: (String) -> Unit,
) {
    val palette = SikemuxTheme.palette
    if (agents.size <= 1) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.padding(start = 4.dp, end = 4.dp, bottom = 12.dp),
        ) {
            AgentMark(provider, size = 20.dp)
            Text(name, style = SikemuxTheme.typography.heading, color = palette.ink)
        }
        return
    }
    Row(
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        modifier = Modifier.horizontalScroll(rememberScrollState()).padding(bottom = 10.dp),
    ) {
        agents.forEach { agent ->
            val on = agent == provider
            Box(
                contentAlignment = Alignment.Center,
                modifier =
                    Modifier
                        .size(38.dp)
                        .clip(RoundedCornerShape(9.dp))
                        .background(if (on) palette.active else Color.Transparent)
                        .clickable(role = Role.Button) { if (!on) onAgent(agent) }
                        .semantics { contentDescription = AgentLooks.label(catalog, agent) },
            ) { AgentMark(agent, size = 20.dp) }
        }
    }
}

@Composable
private fun SearchField(
    query: String,
    placeholder: String,
    onChange: (String) -> Unit,
) {
    val palette = SikemuxTheme.palette
    val style = SikemuxTheme.typography.ui(15f)
    val shape = RoundedCornerShape(SikemuxRadius.control)
    Row(
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .height(44.dp)
                .clip(shape)
                .background(palette.raised)
                .border(1.dp, palette.border, shape)
                .padding(horizontal = 12.dp),
    ) {
        Icon(PhoneIcons.Search, contentDescription = null, tint = palette.tertiary, modifier = Modifier.size(15.dp))
        BasicTextField(
            value = query,
            onValueChange = onChange,
            singleLine = true,
            textStyle = style.copy(color = palette.ink),
            cursorBrush = SolidColor(palette.accent),
            modifier = Modifier.weight(1f),
            decorationBox = { field ->
                if (query.isEmpty()) Text(placeholder, style = style, color = palette.inkFaint, maxLines = 1)
                field()
            },
        )
    }
}

@Immutable
private class ModelRows(
    val provider: String,
    val catalog: List<CatalogAgent>,
    val model: ConfigPicker,
    val onPick: (ConfigPicker, String) -> Unit,
) {
    // The models new chats of the agent started on lately, as they stand below.
    @Composable
    fun Recent(recent: List<RecentModel>) {
        val rows =
            recent.filter { it.provider == null }.mapNotNull {
                    used ->
                model.choices.firstOrNull { it.value == used.model }
            }
        if (rows.isEmpty()) return
        Column(Modifier.padding(bottom = 10.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            SectionLabel("Recent")
            rows.forEach { ChoiceRow(it) }
        }
    }

    // The agent's models under its maker, matched to the search, its older releases folded away until asked.
    @Composable
    fun Models(
        typed: String,
        heading: String,
    ) {
        val palette = SikemuxTheme.palette
        var older by rememberSaveable { mutableStateOf(false) }
        val unfolded = older || typed.isNotEmpty()
        val folds = model.choices.any { it.superseded == true && it.value != model.current }
        val shown =
            model.choices.filter { choice ->
                (unfolded || choice.superseded != true || choice.value == model.current) &&
                    (typed.isEmpty() || words(choice, heading).contains(typed))
            }
        Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
            SectionLabel(heading)
            shown.forEach { ChoiceRow(it) }
            if (folds && typed.isEmpty()) {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(11.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    modifier =
                        Modifier
                            .fillMaxWidth()
                            .height(42.dp)
                            .clickable(role = Role.Button) { older = !older }
                            .padding(horizontal = 10.dp),
                ) {
                    Icon(
                        PhoneIcons.Chevron,
                        contentDescription = null,
                        tint = palette.tertiary,
                        modifier = Modifier.width(17.dp).size(14.dp).rotate(if (older) -90f else 0f),
                    )
                    Text(
                        if (older) "Show less" else "Show more",
                        style = SikemuxTheme.typography.ui(15f),
                        color = palette.tertiary,
                    )
                }
            }
            if (shown.isEmpty()) {
                Text(
                    "No model matches",
                    style = SikemuxTheme.typography.ui(14f),
                    color = palette.tertiary,
                    modifier = Modifier.padding(horizontal = 10.dp, vertical = 12.dp),
                )
            }
        }
    }

    @Composable
    private fun ChoiceRow(choice: ConfigChoice) {
        val palette = SikemuxTheme.palette
        val on = choice.value == model.current
        Row(
            horizontalArrangement = Arrangement.spacedBy(11.dp),
            verticalAlignment = Alignment.CenterVertically,
            modifier =
                Modifier
                    .fillMaxWidth()
                    .height(42.dp)
                    .clip(RoundedCornerShape(9.dp))
                    .background(if (on) palette.active else Color.Transparent)
                    .clickable(role = Role.Button) { onPick(model, choice.value) }
                    .padding(horizontal = 10.dp),
        ) {
            MakerMark(choice.maker, provider, catalog, 17.dp)
            Text(
                choice.label,
                style = SikemuxTheme.typography.ui(15f),
                color = if (on) palette.ink else palette.secondary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f, fill = false),
            )
            if (choice.isDefault == true) {
                Text(
                    "Default",
                    style = SikemuxTheme.typography.ui(12f),
                    color = palette.tertiary,
                )
            }
            Spacer(Modifier.weight(1f))
            if (on) {
                Icon(
                    PhoneIcons.Check,
                    contentDescription = null,
                    tint = palette.accent,
                    modifier = Modifier.size(15.dp),
                )
            }
        }
    }
}

@Composable
private fun SpeedSection(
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
private fun ExpiredSection(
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

private fun words(
    choice: ConfigChoice,
    heading: String,
): String = "${choice.label} ${choice.description.orEmpty()} $heading".lowercase()
