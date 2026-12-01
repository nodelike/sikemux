package com.nodelike.sikemux.chat.transcript

import com.nodelike.sikemux.core.AgentLetter
import com.nodelike.sikemux.core.ChatMessage
import com.nodelike.sikemux.core.ChatRole
import com.nodelike.sikemux.core.ChiefWeek
import com.nodelike.sikemux.core.ClosedCard
import com.nodelike.sikemux.core.LetterKind
import com.nodelike.sikemux.core.OverruledDecision
import com.nodelike.sikemux.core.RuleChange
import com.nodelike.sikemux.core.Store
import com.nodelike.sikemux.core.TeamFold
import com.nodelike.sikemux.core.TeamLine
import com.nodelike.sikemux.core.TriggerFired
import com.nodelike.sikemux.design.AgentSourceKind
import com.nodelike.sikemux.design.resolveAgentSource
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class TranscriptParityTest {
    @Test
    fun resolvesSikemuxAndTriggerSourcesBeforeGenericAgent() {
        assertEquals(AgentSourceKind.Sikemux, resolveAgentSource(provider = "sikemux"))
        assertEquals(AgentSourceKind.Sikemux, resolveAgentSource(provider = "", agentId = "sikemux"))
        assertEquals(AgentSourceKind.Sikemux, resolveAgentSource(provider = "", name = "@Sikemux"))
        assertEquals(AgentSourceKind.Sikemux, resolveAgentSource(provider = "claude", chief = true))
        assertEquals(AgentSourceKind.Trigger, resolveAgentSource(provider = "trigger"))
        assertEquals(AgentSourceKind.Trigger, resolveAgentSource(provider = "", agentId = "trigger"))
        assertEquals(
            AgentSourceKind.Agent,
            resolveAgentSource(provider = "claude", agentId = "agent-1", name = "Otter"),
        )
    }

    @Test
    fun onlyRealPeerAgentsAreOpenableFromSenderPills() {
        assertNull(openableAgentId("sikemux", "sikemux", "Sikemux"))
        assertNull(openableAgentId("trigger", "trigger", "Nightly"))
        assertNull(openableAgentId("", "claude", "Otter"))
        assertEquals("agent-42", openableAgentId("agent-42", "claude", "Otter"))
    }

    @Test
    fun tracksConsecutivePlainTeamLettersForHairlineSeparators() {
        val line =
            TeamLine(
                agents = emptyList(),
                more = 0L,
                messages = 2L,
                from = "m1",
                earlier = 0L,
            )
        val first =
            ChatMessage(
                id = "m1",
                role = ChatRole.USER,
                parts = emptyList(),
                team = TeamFold(id = "t1"),
                letters =
                    listOf(
                        AgentLetter(
                            agentId = "sikemux",
                            name = "Sikemux",
                            cli = "sikemux",
                            text = "First",
                            kind = LetterKind.MESSAGE,
                        ),
                    ),
            )
        val second =
            ChatMessage(
                id = "m2",
                role = ChatRole.USER,
                parts = emptyList(),
                team = TeamFold(id = "t1", line = line),
                letters =
                    listOf(
                        AgentLetter(
                            agentId = "agent-2",
                            name = "Otter",
                            cli = "claude",
                            text = "Second",
                            kind = LetterKind.MESSAGE,
                        ),
                    ),
            )
        val trigger =
            ChatMessage(
                id = "m3",
                role = ChatRole.USER,
                parts = emptyList(),
                letters =
                    listOf(
                        AgentLetter(
                            agentId = "trigger",
                            name = "Cron",
                            cli = "trigger",
                            text = "Run",
                            kind = LetterKind.MESSAGE,
                            trigger = TriggerFired(title = "Cron", prompt = "Check"),
                        ),
                    ),
            )
        val rows = ChatRows.empty.copy(messages = listOf(first, second, trigger))
        val entries = ShownRows.buildEntries(rows = rows, isOpen = { key, _ -> key == FoldKeys.team("t1") })
        assertEquals(3, entries.size)
        assertFalse(entries[0].look.followsTeamLetter)
        assertTrue(entries[1].look.followsTeamLetter)
        assertFalse(entries[2].look.followsTeamLetter)
    }

    @Test
    fun formatsChiefDecisionAndRuleNoticesLikeDesktop() {
        assertEquals("“Use flat left rule”", ChiefNoticeWords.quoted("Use flat left rule"))
        val overruled =
            OverruledDecision(
                project = "/repo/sikemux",
                decision = 7L,
                text = "Keep bubble",
                rule = 3L,
            )
        assertEquals("Overruled", ChiefNoticeWords.overruledHead(overruled))
        assertEquals("Decisions like this come to you from now on", ChiefNoticeWords.overruledWhy(overruled))

        val undone = overruled.copy(undone = true, stillKept = true)
        assertEquals("Overruled, then undone", ChiefNoticeWords.overruledHead(undone))
        assertTrue(ChiefNoticeWords.overruledWhy(undone)!!.contains("Playbook"))

        val closed =
            ClosedCard(
                project = "/repo/sikemux",
                card = 12L,
                title = "Fix transcript",
                commit = "abcdef123456",
            )
        assertEquals("Closed by itself", ChiefNoticeWords.closedHead(closed))
        assertEquals("The check passed on abcdef1", ChiefNoticeWords.checkPassed(closed.commit))

        val moved =
            RuleChange(
                project = "/repo/sikemux",
                rule = 1L,
                text = "No bubbles",
                by = "Chief",
                store = Store.PERSONAL,
                moved = true,
            )
        assertEquals("Rule moved" to "to yours", ChiefNoticeWords.ruleChange(moved))

        val week = ChiefWeek(from = 0L, to = 1000L, decided = 1L, overruled = 0L, answered = 1L, asPicked = 1L)
        assertEquals(
            "Last week I decided 1 thing, and you overruled none. You answered 1 of 1 ask as I picked.",
            ChiefNoticeWords.weekCount(week),
        )
    }
}
