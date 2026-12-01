package com.nodelike.sikemux.asks

import com.nodelike.sikemux.core.CallAsker
import com.nodelike.sikemux.core.CallKind
import com.nodelike.sikemux.core.CallPage
import com.nodelike.sikemux.core.CallState
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.core.WireJson
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Test

class CallPagesTest {
    private fun baseCall(
        asker: CallAsker = CallAsker(agentId = "agent-chief", name = "Chief", cli = "claude", chief = true),
        about: CallAsker? = null,
        page: CallPage? = null,
        morePages: List<CallPage>? = null,
    ) = PersonCall(
        id = "question-93c4516383904d5390d956f29570b258",
        project = "/work/sikemux",
        kind = CallKind.TASTE,
        title = "Mobile dock + New Chat layout",
        asker = asker,
        about = about,
        page = page,
        morePages = morePages,
        question = "Which bottom dock + New Chat layout should we ship?",
        options = emptyList(),
        canHandBack = false,
        raisedAt = 1_700_000_000_000L,
        state = CallState.OPEN,
    )

    @Test
    fun decodesPageAndMorePagesFromWireJson() {
        val raw =
            """
            {
              "id": "question-93c4516383904d5390d956f29570b258",
              "project": "/work/sikemux",
              "kind": "taste",
              "title": "Mobile dock + New Chat layout",
              "asker": { "agentId": "agent-chief", "name": "Chief", "cli": "claude", "chief": true },
              "page": { "id": "3d770817f2de487198ac1fa6a1b3d56e", "title": "Mobile dock mockups" },
              "morePages": [
                { "id": "second-page-id", "title": "New Chat sheet states" }
              ],
              "question": "Which bottom dock + New Chat layout should we ship?",
              "options": [],
              "canHandBack": false,
              "raisedAt": 1700000000000,
              "state": "open"
            }
            """.trimIndent()

        val decoded = WireJson.decodeFromString<PersonCall>(raw)

        assertEquals(
            listOf(
                CallPage(id = "3d770817f2de487198ac1fa6a1b3d56e", title = "Mobile dock mockups"),
                CallPage(id = "second-page-id", title = "New Chat sheet states"),
            ),
            CallWords.pages(decoded),
        )
    }

    @Test
    fun resolvesSingleMultipleAndDeduplicatedPages() {
        val primary = CallPage(id = "p1", title = "Primary mockup")
        val secondary = CallPage(id = "p2", title = "Follow-up mockup")
        val blank = CallPage(id = "   ", title = "Ignored")

        assertEquals(emptyList<CallPage>(), CallWords.pages(baseCall()))
        assertEquals(listOf(primary), CallWords.pages(baseCall(page = primary)))
        assertEquals(
            listOf(primary, secondary),
            CallWords.pages(baseCall(page = primary, morePages = listOf(primary, secondary, blank))),
        )
        assertEquals(listOf(secondary), CallWords.pages(baseCall(page = null, morePages = listOf(secondary))))
    }

    @Test
    fun formatsArtifactTitleAndOwnerSubtitle() {
        assertEquals("Mobile dock", CallWords.artifactTitle(CallPage(id = "p1", title = "  Mobile dock  ")))
        assertEquals(CallWords.ARTIFACT, CallWords.artifactTitle(CallPage(id = "p1", title = "   ")))

        val aboutHanami = CallAsker(agentId = "agent-hanami", name = "Hanami", cli = "claude")
        assertEquals("@Hanami's artifact", CallWords.artifactSubtitle(baseCall(about = aboutHanami)))
        assertEquals("@Chief's artifact", CallWords.artifactSubtitle(baseCall()))

        val prefixed = CallAsker(agentId = "agent-chisato", name = "@Chisato", cli = "claude")
        assertEquals("@Chisato's artifact", CallWords.artifactSubtitle(baseCall(about = prefixed)))

        val blankAsker = CallAsker(agentId = "agent-x", name = "   ", cli = "claude")
        assertEquals(CallWords.IN_ARTIFACTS, CallWords.artifactSubtitle(baseCall(asker = blankAsker)))
    }
}
