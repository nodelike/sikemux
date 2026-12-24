package com.nodelike.sikemux.auth

import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.Dp
import com.nodelike.sikemux.core.SharedOrg
import com.nodelike.sikemux.core.orgLogo
import com.nodelike.sikemux.design.LogoTile
import com.nodelike.sikemux.design.rememberPicture

/** An org's logo, else its server's when that server is the org's alone, else a letter. */
@Composable
fun OrgTile(
    org: SharedOrg,
    ownServer: ServerSummary?,
    size: Dp,
    modifier: Modifier = Modifier,
) = LogoTile(org.name, orgLogo(org.logo) ?: rememberPicture(ownServer?.iconUrl, size), size, modifier)
