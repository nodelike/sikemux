package com.nodelike.sikemux.app

import com.nodelike.sikemux.core.CatalogAgent
import com.nodelike.sikemux.core.ChatView
import com.nodelike.sikemux.core.DeviceView
import com.nodelike.sikemux.core.ListedPage
import com.nodelike.sikemux.core.PageHtml
import com.nodelike.sikemux.core.ShowcaseWorld
import com.nodelike.sikemux.core.SnoozePreset
import com.nodelike.sikemux.core.WireJson
import kotlinx.serialization.builtins.ListSerializer
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class ShowcaseHarnessTest {
    @Test
    fun bundledShowcaseWorldDecodesAllWirePayloads() {
        val world = ShowcaseHarness.buildWorld(now = 1_760_000_500_000L)

        val studio = WireJson.decodeFromString<DeviceView>(world.viewFor(ShowcaseWorld.STUDIO_CORE))
        assertEquals(3, studio.inbox.agents.size)
        assertEquals(2, studio.sessions.size)
        assertEquals(2, studio.calls.orEmpty().size)

        val mini = WireJson.decodeFromString<DeviceView>(world.viewFor(ShowcaseWorld.MINI_CORE))
        assertEquals(1, mini.inbox.agents.size)

        val catalog =
            WireJson.decodeFromString(
                ListSerializer(CatalogAgent.serializer()),
                world.calls.getValue("agentCatalog"),
            )
        assertEquals(2, catalog.size)

        val pages = WireJson.decodeFromString(ListSerializer(ListedPage.serializer()), world.calls.getValue("pages"))
        assertEquals(2, pages.size)

        val pageHtml = WireJson.decodeFromString<PageHtml>(world.calls.getValue("page"))
        assertTrue(pageHtml.html.orEmpty().contains("Startup latency report"))

        val presets =
            WireJson.decodeFromString(
                ListSerializer(SnoozePreset.serializer()),
                world.calls.getValue("snoozePresets"),
            )
        assertEquals(2, presets.size)

        val chat = WireJson.decodeFromString<ChatView>(world.chats.getValue(ShowcaseHarness.CHAT_ADAPTER_HUNT))
        assertEquals("Showcase chat", chat.head.title)
    }
}
