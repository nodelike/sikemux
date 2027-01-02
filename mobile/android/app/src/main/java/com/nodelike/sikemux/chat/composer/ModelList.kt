package com.nodelike.sikemux.chat.composer

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.itemsIndexed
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
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.CatalogAgent
import com.nodelike.sikemux.core.ConfigChoice
import com.nodelike.sikemux.core.ConfigPicker
import com.nodelike.sikemux.core.ExpiredCache
import com.nodelike.sikemux.core.ModelRoute
import com.nodelike.sikemux.core.RecentModel
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SectionLabel
import com.nodelike.sikemux.design.SikemuxTheme

// A model new chats of the agent started on lately: one of its own, or a connected provider's.
private sealed interface RecentRow {
    data class Own(
        val choice: ConfigChoice,
    ) : RecentRow

    data class Routed(
        val route: ModelRoute,
        val model: String,
    ) : RecentRow
}

private fun recentRows(
    picker: ConfigPicker,
    recent: List<RecentModel>,
    routes: List<ModelRoute>,
): List<RecentRow> =
    recent.mapNotNull { used ->
        if (used.provider == null) {
            picker.choices.firstOrNull { it.value == used.model }?.let { RecentRow.Own(it) }
        } else {
            routes.firstOrNull { it.id == used.provider && used.model in it.models }
                ?.let { RecentRow.Routed(it, used.model) }
        }
    }.distinct()

private fun ConfigPicker.shown(
    unfolded: Boolean,
    typed: String,
    heading: String,
): List<ConfigChoice> =
    choices.filter { choice ->
        (unfolded || choice.superseded != true || choice.value == current) &&
            (typed.isEmpty() || words(choice, heading).contains(typed))
    }

// The agent's models under its maker, those of each connected provider it runs under the provider, and above them the
// ones picked lately.
@Composable
internal fun ConfigModelList(
    provider: String,
    catalog: List<CatalogAgent>,
    model: ConfigPicker?,
    recent: List<RecentModel>,
    typed: String,
    heading: String,
    paid: Boolean,
    offers: RouteOffers,
    expiredCache: ExpiredCache?,
    hasFooter: Boolean,
    onPick: (ConfigPicker, String) -> Unit,
    onSummarise: (Boolean) -> Unit,
) {
    var older by rememberSaveable(provider) { mutableStateOf(false) }
    val unfolded = older || typed.isNotEmpty()
    val recents =
        remember(model, recent, offers.routes) { model?.let { recentRows(it, recent, offers.routes) }.orEmpty() }
    val folds =
        remember(model) {
            model?.choices?.any { it.superseded == true && it.value != model.current } == true
        }
    val shown =
        remember(model, unfolded, typed, heading) {
            model?.shown(unfolded, typed, heading).orEmpty()
        }
    val routed =
        remember(offers.routes, typed) {
            offers.routes.map { it to it.matching(typed) }.filter { (_, models) -> models.isNotEmpty() }
        }

    LazyColumn(
        verticalArrangement = Arrangement.spacedBy(2.dp),
        contentPadding = PaddingValues(bottom = if (hasFooter) 10.dp else 0.dp),
        modifier = Modifier.fillMaxWidth(),
    ) {
        if (model != null) {
            val own: @Composable (ConfigChoice) -> Unit = { choice ->
                PickRow(
                    label = choice.label,
                    on = offers.picked == null && choice.value == model.current,
                    onClick = { onPick(model, choice.value) },
                    facts = if (paid) choice.description.orEmpty() else "",
                    isDefault = choice.isDefault == true,
                ) { MakerMark(choice.maker, provider, catalog, 17.dp) }
            }
            if (typed.isEmpty()) recentItems(provider, recents, offers, own)
            ownItems(heading, shown, alone = routed.isEmpty(), own)
            if (folds && typed.isEmpty()) {
                item(key = "show-more") { ShowMoreRow(older) { older = !older } }
            }
            routed.forEach { (route, models) -> routeItems(provider, route, models, offers) }
        }
        if (typed.isEmpty() && expiredCache != null) {
            item(key = "expired") { ExpiredSection(expiredCache, onSummarise) }
        }
    }
}

private fun LazyListScope.recentItems(
    provider: String,
    recents: List<RecentRow>,
    offers: RouteOffers,
    own: @Composable (ConfigChoice) -> Unit,
) {
    if (recents.isEmpty()) return
    item(key = "recent-label") { SectionLabel("Recent") }
    itemsIndexed(recents, key = { at, _ -> "recent:$at" }) { _, row ->
        when (row) {
            is RecentRow.Own -> own(row.choice)
            is RecentRow.Routed -> RouteRow(provider, row.route, row.model, offers)
        }
    }
    item(key = "recent-gap") { Spacer(Modifier.height(10.dp)) }
}

private fun LazyListScope.ownItems(
    heading: String,
    shown: List<ConfigChoice>,
    alone: Boolean,
    own: @Composable (ConfigChoice) -> Unit,
) {
    if (shown.isNotEmpty() || alone) item(key = "models-label") { SectionLabel(heading) }
    itemsIndexed(shown, key = { at, choice -> "model:$at:${choice.value}" }) { _, choice -> own(choice) }
    if (shown.isEmpty() && alone) {
        item(key = "no-matches") {
            Text(
                "No model matches",
                style = SikemuxTheme.typography.ui(14f),
                color = SikemuxTheme.palette.tertiary,
                modifier = Modifier.padding(horizontal = 10.dp, vertical = 12.dp),
            )
        }
    }
}

@Composable
private fun ShowMoreRow(
    older: Boolean,
    onClick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    Row(
        horizontalArrangement = Arrangement.spacedBy(11.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .height(42.dp)
                .clickable(role = Role.Button, onClick = onClick)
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

private fun words(
    choice: ConfigChoice,
    heading: String,
): String = "${choice.label} ${choice.description.orEmpty()} $heading".lowercase()
