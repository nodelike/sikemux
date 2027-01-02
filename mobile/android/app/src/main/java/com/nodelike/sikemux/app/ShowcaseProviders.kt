package com.nodelike.sikemux.app

import com.nodelike.sikemux.core.WireJson
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject

/** What the showcase host answers about the model providers it is connected to, and its Playbook. */
internal object ShowcaseProviders {
    const val CLAUDE_MODELS =
        """{"id":"model","current":"opus","choices":[
          {"value":"opus","label":"Opus 5.6","description":"For hard work","isDefault":true},
          {"value":"sonnet","label":"Sonnet 5.6","description":"For everyday work"},
          {"value":"haiku","label":"Haiku 5.5","description":"Fastest"}]}"""

    const val CLAUDE_EFFORT =
        """{"id":"effort","current":"high","choices":[
          {"value":"low","label":"Low"},{"value":"medium","label":"Medium"},
          {"value":"high","label":"High","isDefault":true}]}"""

    const val ROUTES =
        """[
          {"id":"omlx","label":"oMLX","local":true,
           "models":["qwen4-oq4e","cyber-frost","Qwen3.5-4B-4bit"],
           "facts":{"qwen4-oq4e":{"context":262144,"toolCall":true},
                    "cyber-frost":{"context":131072,"toolCall":true}},
           "works":{}},
          {"id":"openrouter","label":"OpenRouter","local":false,
           "models":["moonshotai/kimi-k2","z-ai/glm-4.6"],
           "facts":{"moonshotai/kimi-k2":{"context":262144,"input":0.6,"output":2.5,"toolCall":true},
                    "z-ai/glm-4.6":{"context":204800,"input":0.6,"output":2.2,"toolCall":true}},
           "works":{}}
        ]"""

    // The choices this chat saved when it started, one of which the provider no longer runs.
    private const val SAVED_MODELS =
        """{"id":"model","current":"sikemux-omlx/cyber-frost","choices":[
          {"value":"opus","label":"Opus 5.6"},{"value":"sonnet","label":"Sonnet 5.6"},
          {"value":"sikemux-omlx/cyber-frost","label":"cyber-frost"},
          {"value":"sikemux-omlx/qwen3-retired","label":"qwen3-retired"}]}"""

    const val ATTENTION_SNAPSHOT =
        """{"policy":{"quietHoursEnabled":true,"quietHoursStartMin":0,"quietHoursEndMin":480,
            "deckWindowsMin":[600,960],"dailyTasteCap":5,"batchAllTasteAsks":false,
            "muteNonUrgentCompletionPushes":false},"deckQueued":2}"""

    const val ATTENTION =
        """{"snapshot":$ATTENTION_SNAPSHOT,
          "outbound":{"rules":[{"id":"channel","scope":"channel","targetPattern":"#releases",
            "maxSends":3,"windowSecs":3600,"overflow":"bundle"}]}}"""

    fun playbookJson(now: Long): String =
        """{"rules":[{"id":1,"text":"Run the migration checks before asking to apply one"}],"graduationCandidates":[
          {"id":"migrations","project":"/Users/demo/proj/sikemux","pattern":"index migration",
           "proposedRule":"Apply index migrations once their checks pass",
           "sampleQuestion":"Run index migration now?","pickedLabel":"Apply migration",
           "matches":6,"total":6,"matchPct":100,"overrules":0,"lastAt":${now - 7_200_000}}]}"""

    fun paidBy(
        provider: String,
        agentId: String,
    ): String =
        """{"id":"$agentId","provider":"claude","project":"proj-sikemux","cwd":"/Users/demo/proj/sikemux",
          "title":"Fix the login redirect","permissionMode":"bypass","modelProvider":"$provider"}"""

    fun withSavedModels(chatJson: String): String {
        val chat = WireJson.parseToJsonElement(chatJson).jsonObject
        val head = chat.getValue("head").jsonObject + ("model" to WireJson.parseToJsonElement(SAVED_MODELS))
        return JsonObject(chat + ("head" to JsonObject(head))).toString()
    }

    /** The same running turn in the moment between two steps, when the host names no activity. */
    fun betweenSteps(chatJson: String): String {
        val chat = WireJson.parseToJsonElement(chatJson).jsonObject
        val head = chat.getValue("head").jsonObject - "activity" - "activeTool"
        return JsonObject(chat + ("head" to JsonObject(head))).toString()
    }
}
