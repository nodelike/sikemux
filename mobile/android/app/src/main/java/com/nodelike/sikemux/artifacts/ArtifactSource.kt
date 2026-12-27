package com.nodelike.sikemux.artifacts

import com.nodelike.sikemux.core.HostCallError
import com.nodelike.sikemux.core.Hub
import com.nodelike.sikemux.core.ListedPage
import com.nodelike.sikemux.core.PageAsset
import com.nodelike.sikemux.core.PageAssetParams
import com.nodelike.sikemux.core.PageHtml
import com.nodelike.sikemux.core.PageParams
import com.nodelike.sikemux.core.PageShare
import com.nodelike.sikemux.core.PageVersions
import com.nodelike.sikemux.core.PageVersionsParams
import com.nodelike.sikemux.core.PagesParams
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.PinPageParams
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

    /** The page's listing as the host has it now, without its content. */
    suspend fun latest(
        core: String,
        id: String,
    ): ListedPage?

    suspend fun readAsset(
        core: String,
        id: String,
        asset: String,
        offset: Long,
        length: Long,
        timeoutMs: Long,
    ): PageAsset = throw UnsupportedOperationException("pageAsset is not implemented by this source")

    suspend fun versions(
        core: String,
        id: String,
    ): PageVersions = throw UnsupportedOperationException("pageVersions is not implemented by this source")

    suspend fun pin(
        core: String,
        id: String,
        pinned: Boolean,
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
    ): PageHtml {
        val conn = connection(core)
        val lazy =
            conn.call(
                PhoneCall.Page,
                PageParams(id = id, skipPicture = true, lazyAssets = true),
                timeoutMs,
            )
        if (lazy.lazyAssets == true) return lazy
        return conn.call(
            PhoneCall.Page,
            PageParams(id = id, skipPicture = true, standalone = true),
            timeoutMs,
        )
    }

    override suspend fun latest(
        core: String,
        id: String,
    ): ListedPage? =
        connection(core).call(PhoneCall.Page, PageParams(id = id, skipHtml = true, skipPicture = true)).page

    override suspend fun readAsset(
        core: String,
        id: String,
        asset: String,
        offset: Long,
        length: Long,
        timeoutMs: Long,
    ): PageAsset =
        connection(core).call(
            PhoneCall.PageAsset,
            PageAssetParams(id = id, asset = asset, offset = offset, length = length),
            timeoutMs,
        )

    override suspend fun versions(
        core: String,
        id: String,
    ): PageVersions = connection(core).call(PhoneCall.PageVersions, PageVersionsParams(id = id))

    override suspend fun pin(
        core: String,
        id: String,
        pinned: Boolean,
    ) {
        connection(core).call(PhoneCall.PinPage, PinPageParams(id = id, pinned = pinned))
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
