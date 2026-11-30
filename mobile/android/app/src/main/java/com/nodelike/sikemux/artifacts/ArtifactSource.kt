package com.nodelike.sikemux.artifacts

import com.nodelike.sikemux.core.HostCallError
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.KeepPageParams
import com.nodelike.sikemux.core.ListedPage
import com.nodelike.sikemux.core.PageHtml
import com.nodelike.sikemux.core.PageParams
import com.nodelike.sikemux.core.PageShare
import com.nodelike.sikemux.core.PagesParams
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.SharePageParams
import com.nodelike.sikemux.core.call
import uniffi.sikemux_mobile.ConnectionInterface

interface ArtifactSource {
    suspend fun list(
        core: String,
        params: PagesParams,
    ): List<ListedPage>

    suspend fun read(
        core: String,
        id: String,
        timeoutMs: Long,
    ): PageHtml

    suspend fun keep(
        core: String,
        id: String,
        keep: Boolean,
    )

    suspend fun share(
        core: String,
        params: SharePageParams,
    ): PageShare

    suspend fun stopShare(
        core: String,
        id: String,
    )
}

class HubArtifactSource(
    private val hub: Hub,
) : ArtifactSource {
    override suspend fun list(
        core: String,
        params: PagesParams,
    ): List<ListedPage> = connection(core).call(PhoneCall.Pages, params)

    override suspend fun read(
        core: String,
        id: String,
        timeoutMs: Long,
    ): PageHtml =
        connection(core).call(
            PhoneCall.Page,
            PageParams(id = id, skipPicture = true, standalone = true),
            timeoutMs,
        )

    override suspend fun keep(
        core: String,
        id: String,
        keep: Boolean,
    ) {
        connection(core).call(PhoneCall.KeepPage, KeepPageParams(id = id, keep = keep))
    }

    override suspend fun share(
        core: String,
        params: SharePageParams,
    ): PageShare = connection(core).call(PhoneCall.SharePage, params)

    override suspend fun stopShare(
        core: String,
        id: String,
    ) {
        connection(core).call(PhoneCall.StopPageShare, PageParams(id = id))
    }

    private fun connection(core: String): ConnectionInterface =
        hub.live(core).connection ?: throw HostCallError.NotConnected(core)
}
