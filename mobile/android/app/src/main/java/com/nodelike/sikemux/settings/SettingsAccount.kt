package com.nodelike.sikemux.settings

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.auth.AccountState
import com.nodelike.sikemux.auth.Registration
import com.nodelike.sikemux.auth.ServerSummary
import com.nodelike.sikemux.auth.isSignedIn
import com.nodelike.sikemux.auth.joinedNames
import com.nodelike.sikemux.auth.keptProfile
import com.nodelike.sikemux.auth.listed
import com.nodelike.sikemux.auth.needsSomeone
import com.nodelike.sikemux.core.ServerId
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.BrandMarks
import com.nodelike.sikemux.design.InsetActionRow
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.StatusDot

/** Who Settings says is signed in: the Sikemux Cloud account, or the person at their company when that is all they have. */
@Immutable
internal data class SignedInAs(
    val name: String?,
    val line: String,
    val imageUrl: String? = null,
    val providerMark: ImageVector? = null,
    val company: ServerSummary? = null,
    val registration: Registration? = null,
) {
    val server: ServerId get() = company?.id ?: ServerId.CLOUD

    companion object {
        fun of(servers: List<ServerSummary>): SignedInAs {
            val companies = servers.listed().filter { !it.isCloud && it.accountState.keptProfile != null }
            val first = companies.firstOrNull()
            if (first == null || servers.cloudSignedIn) return cloud(servers)
            // A company that gives no name gives an address instead, which is not shown.
            val names = companies.mapNotNull { it.accountState.keptProfile?.name }.filter { '@' !in it }
            return SignedInAs(
                name = names.firstOrNull(),
                line = companies.map(ServerSummary::displayName).joinedNames(),
                company = first,
            )
        }

        private fun cloud(servers: List<ServerSummary>): SignedInAs {
            val account = servers.firstOrNull(ServerSummary::isCloud)?.accountState as? AccountState.SignedIn
            val provider = account?.profile?.providerName
            return SignedInAs(
                name = account?.profile?.name,
                line = "Signed in with ${provider ?: "email"}",
                imageUrl = account?.profile?.imageUrl,
                providerMark = providerBrandVector(provider),
                registration = account?.registration,
            )
        }
    }
}

internal val List<ServerSummary>.cloudSignedIn: Boolean
    get() = any { it.isCloud && it.isSignedIn }

/** Opens the list of servers, saying how many there are, or that one of them needs the person. */
@Composable
internal fun ServersRow(
    servers: List<ServerSummary>,
    onOpen: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val listed = servers.listed()
    InsetActionRow(
        title = "Servers",
        onClick = onOpen,
        icon = { BrandMark(PhoneIcons.Server, size = 18.dp, tint = palette.secondary) },
        end = {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
            ) {
                if (listed.any(ServerSummary::needsSomeone)) {
                    StatusDot(palette.warn, Modifier.semantics { contentDescription = "Needs attention" })
                } else if (listed.size > 1) {
                    Text("${listed.size}", style = SikemuxTheme.typography.meta, color = palette.tertiary)
                }
                BrandMark(PhoneIcons.Chevron, size = 14.dp, tint = palette.tertiary)
            }
        },
    )
}

private fun providerBrandVector(providerName: String?): ImageVector? =
    when (providerName?.lowercase()) {
        "google" -> BrandMarks.google
        "github" -> BrandMarks.github
        "apple" -> BrandMarks.apple
        "microsoft" -> BrandMarks.microsoft
        else -> null
    }
