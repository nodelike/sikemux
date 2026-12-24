package com.nodelike.sikemux.settings

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import com.nodelike.sikemux.auth.IconTile
import com.nodelike.sikemux.auth.ServerForm
import com.nodelike.sikemux.auth.Servers
import com.nodelike.sikemux.auth.SheetHeading
import com.nodelike.sikemux.auth.othersStay
import com.nodelike.sikemux.core.ServerId
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxSpace

/** The sign-in form again, over the servers already here, none of which it touches. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun AddServerSheet(
    servers: Servers,
    onCloud: (email: String) -> Unit,
    onJoined: (ServerId) -> Unit,
    onClose: () -> Unit,
) {
    val all by servers.all.collectAsState()
    SikemuxSheet(onDismissRequest = onClose) {
        Column(
            verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
            modifier = Modifier.verticalScroll(rememberScrollState()),
        ) {
            ServerForm(servers = servers, onCloud = { onCloud(it) }, onJoined = onJoined, compact = true) {
                SheetHeading("Add a server", all.othersStay(besides = null)) { IconTile(PhoneIcons.Server) }
            }
        }
    }
}
