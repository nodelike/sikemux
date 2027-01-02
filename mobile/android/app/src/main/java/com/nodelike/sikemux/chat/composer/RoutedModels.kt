package com.nodelike.sikemux.chat.composer

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.ConfigChoice
import com.nodelike.sikemux.core.ConfigPicker
import com.nodelike.sikemux.core.ModelRoute
import com.nodelike.sikemux.core.RecentModel
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SectionLabel
import com.nodelike.sikemux.design.SikemuxTheme
import java.text.NumberFormat
import java.util.Locale

// The connected providers a new chat can start on, and the one picked.
@Immutable
data class RouteOffers(
    val routes: List<ModelRoute> = emptyList(),
    val picked: RoutePick? = null,
    val onPick: (RoutePick) -> Unit = {},
)

private const val ROUTE_PREFIX = "sikemux-"
private val prefixedAgents = setOf("opencode", "pi", "omp")

// The agent's own models, without the connected providers' it also names.
internal fun ownModels(picker: ConfigPicker): ConfigPicker =
    picker.copy(choices = picker.choices.filterNot { it.value.startsWith(ROUTE_PREFIX) })

// The models of a chat a connected provider pays for: the provider's as it lists them now, else those the chat saved
// that are its own, and always the one the chat is on.
internal fun paidModels(
    agent: String,
    paidBy: String,
    picker: ConfigPicker,
    route: ModelRoute?,
): ConfigPicker {
    val prefix = "$ROUTE_PREFIX$paidBy/"
    val current = picker.current
    val prefixed =
        agent in prefixedAgents || current.startsWith(prefix) || picker.choices.any { it.value.startsWith(prefix) }
    val listed = if (prefixed) picker.choices.filter { it.value.startsWith(prefix) } else picker.choices
    val same = { a: String, b: String -> a.removePrefix(prefix) == b.removePrefix(prefix) }
    val offered =
        if (route == null || route.models.isEmpty()) {
            listed
        } else {
            route.models.map { model ->
                val saved = listed.firstOrNull { same(it.value, model) }
                ConfigChoice(
                    value = saved?.value ?: if (prefixed) prefix + model else model,
                    label = model,
                    description = routeFacts(route, model).ifEmpty { null },
                    isDefault = saved?.isDefault,
                )
            }
        }
    val on = offered.firstOrNull { current.isNotEmpty() && same(it.value, current) }
    val kept = ConfigChoice(value = current, label = current.removePrefix(prefix))
    return picker.copy(
        current = on?.value ?: current,
        choices = if (on == null && current.isNotEmpty()) offered + kept else offered,
    )
}

// The models a provider's chats started on lately, as `picker` names them.
internal fun paidRecent(
    paidBy: String,
    picker: ConfigPicker,
    recent: List<RecentModel>,
): List<RecentModel> {
    val prefix = "$ROUTE_PREFIX$paidBy/"
    return recent.filter { it.provider == paidBy }.mapNotNull { used ->
        picker.choices.firstOrNull { it.value.removePrefix(prefix) == used.model.removePrefix(prefix) }
            ?.let { RecentModel(it.value) }
    }
}

// The route's models matched to the search, by their name, what is known of them and the provider's name.
internal fun ModelRoute.matching(typed: String): List<String> =
    if (typed.isEmpty()) {
        models
    } else {
        models.filter { "$it ${routeFacts(this, it)} $label".lowercase().contains(typed) }
    }

// Context and price per million tokens, as the Mac's menu words them.
internal fun routeFacts(
    route: ModelRoute,
    model: String,
): String {
    val name = model.removeSuffix("[1m]")
    val facts = route.facts[name]
    val input = facts?.input
    val output = facts?.output
    return listOfNotNull(
        facts?.let { "${ContextFill.tokens(it.context.toDouble())} context" },
        if (input != null && output != null) "$${price(input)}/$${price(output)} per 1M" else null,
    ).joinToString(" · ")
}

private fun price(usd: Double): String =
    NumberFormat.getNumberInstance(Locale.ENGLISH).apply { maximumFractionDigits = 2 }.format(usd)

internal fun LazyListScope.routeItems(
    provider: String,
    route: ModelRoute,
    shown: List<String>,
    offers: RouteOffers,
) {
    item(key = "route:${route.id}") {
        val heading = if (route.local && !route.label.startsWith("Local")) "${route.label} · local" else route.label
        SectionLabel(heading, modifier = Modifier.padding(top = 10.dp))
    }
    itemsIndexed(shown, key = { at, model -> "route:${route.id}:$at:$model" }) { _, model ->
        RouteRow(provider, route, model, offers)
    }
}

@Composable
internal fun RouteRow(
    provider: String,
    route: ModelRoute,
    model: String,
    offers: RouteOffers,
) {
    val pick = RoutePick(model, route.id)
    PickRow(
        label = model,
        on = offers.picked == pick,
        onClick = { offers.onPick(pick) },
        facts = routeFacts(route, model),
    ) { AgentMark(provider, size = 17.dp) }
}

// One model in the menu: its mark, its name over what is known of it, and a check on the one picked.
@Composable
internal fun PickRow(
    label: String,
    on: Boolean,
    onClick: () -> Unit,
    facts: String = "",
    isDefault: Boolean = false,
    mark: @Composable () -> Unit,
) {
    val palette = SikemuxTheme.palette
    Row(
        horizontalArrangement = Arrangement.spacedBy(11.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .heightIn(min = 42.dp)
                .clip(RoundedCornerShape(9.dp))
                .background(if (on) palette.active else Color.Transparent)
                .clickable(role = Role.Button, onClick = onClick)
                .semantics { selected = on }
                .padding(horizontal = 10.dp, vertical = if (facts.isEmpty()) 0.dp else 6.dp),
    ) {
        mark()
        Row(
            horizontalArrangement = Arrangement.spacedBy(11.dp),
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.weight(1f),
        ) {
            Column(verticalArrangement = Arrangement.spacedBy(1.dp), modifier = Modifier.weight(1f, fill = false)) {
                Text(
                    label,
                    style = SikemuxTheme.typography.ui(15f),
                    color = if (on) palette.ink else palette.secondary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                if (facts.isNotEmpty()) {
                    Text(
                        facts,
                        style = SikemuxTheme.typography.ui(12f),
                        color = palette.tertiary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
            if (isDefault) Text("Default", style = SikemuxTheme.typography.ui(12f), color = palette.tertiary)
        }
        if (on) {
            Icon(PhoneIcons.Check, contentDescription = null, tint = palette.accent, modifier = Modifier.size(15.dp))
        }
    }
}
