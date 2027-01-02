package com.nodelike.sikemux.chat.composer

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.CatalogAgent
import com.nodelike.sikemux.core.ChatFailure
import com.nodelike.sikemux.core.ConfigPicker
import com.nodelike.sikemux.core.ContextUsage
import com.nodelike.sikemux.core.ExpiredCache
import com.nodelike.sikemux.core.RecentModel
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxTheme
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
    offers: RouteOffers = RouteOffers(),
    // The connected provider paying for the chat, whose models `model` then holds.
    payer: String? = null,
) {
    val haptics = LocalHaptics.current
    val name = AgentLooks.label(catalog, provider)
    val heading = payer ?: catalog.firstOrNull { it.type == provider }?.maker ?: name
    val density = LocalDensity.current
    val imeVisible = WindowInsets.ime.getBottom(density) > 0
    var query by rememberSaveable { mutableStateOf("") }
    var searchFocused by remember { mutableStateOf(false) }
    val typed = query.trim().lowercase()
    val searching = typed.isNotEmpty() || (searchFocused && imeVisible)
    val pick: (ConfigPicker, String) -> Unit = { picker, value ->
        haptics.select()
        onPick(picker, value)
    }
    val felt =
        offers.copy(
            onPick = {
                haptics.select()
                offers.onPick(it)
            },
        )
    val shownUsage = usage?.takeIf { !searching }
    val shownEffort = effort?.takeIf { !searching && offers.picked == null && it.choices.isNotEmpty() }
    val shownSpeed = speed?.takeIf { !searching && it.choices.size > 1 }
    val hasFooter = shownUsage != null || shownEffort != null || shownSpeed != null
    val hasBody = model != null || (typed.isEmpty() && expiredCache != null)

    SikemuxSheet(
        onDismissRequest = onDismissRequest,
        header = {
            AgentStrip(provider, name, agents, catalog, onAgent)
            if (unread != null) UnreadNotice(unread, name, hostName)
            if (model != null) {
                SearchField(query, "Search $name's models…", onFocusChange = { searchFocused = it }) { query = it }
            }
        },
        footer =
            if (hasFooter) {
                {
                    ConfigFooter(
                        hasBody = hasBody,
                        brand = AgentLooks.ringBrand(catalog, provider),
                        model = model,
                        usage = shownUsage,
                        effort = shownEffort,
                        speed = shownSpeed,
                        onPick = pick,
                    )
                }
            } else {
                null
            },
    ) {
        if (hasBody) {
            ConfigModelList(
                provider = provider,
                catalog = catalog,
                model = model,
                recent = recent,
                typed = typed,
                heading = heading,
                paid = payer != null,
                offers = felt,
                expiredCache = expiredCache,
                hasFooter = hasFooter,
                onPick = pick,
                onSummarise = onSummarise,
            )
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
    onFocusChange: (Boolean) -> Unit,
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
            modifier = Modifier.weight(1f).onFocusChanged { onFocusChange(it.isFocused) },
            decorationBox = { field ->
                if (query.isEmpty()) Text(placeholder, style = style, color = palette.inkFaint, maxLines = 1)
                field()
            },
        )
    }
}
