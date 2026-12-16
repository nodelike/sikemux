package com.nodelike.sikemux.auth

import kotlinx.serialization.json.JsonElement
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.assertThrows
import java.util.Base64

class AccountRepliesTest {
    @Test
    fun clerkErrorsCarryTheirStatusCodeAndLongMessage() {
        val body = """{"errors":[{"code":"form_password_incorrect","message":"short","long_message":"Long words."}]}"""
        val problem = assertThrows<AccountProblem> { ClerkClient.readClerkReply(422, body) }
        assertEquals(422, problem.status)
        assertEquals("form_password_incorrect", problem.code)
        assertEquals("Long words.", problem.message)
    }

    @Test
    fun aClerkErrorPageThatIsNotJsonStillSaysSomething() {
        val problem = assertThrows<AccountProblem> { ClerkClient.readClerkReply(502, "<html>") }
        assertEquals(502, problem.status)
        assertEquals("Something went wrong; try again.", problem.message)
    }

    @Test
    fun aClerkReplyUnwrapsItsResponse() {
        val reply = ClerkClient.readClerkReply(200, """{"response":{"id":"sia_1"},"client":null}""")
        assertEquals("""{"id":"sia_1"}""", reply.response.toString())
        assertNull(reply.client)
    }

    @Test
    fun jwtExpiryIsReadInMillis() {
        val payload = Base64.getUrlEncoder().withoutPadding().encodeToString("""{"exp":1700000000}""".toByteArray())
        assertEquals(1_700_000_000_000L, ClerkClient.jwtExpiryMillis("head.$payload.sig"))
        assertNull(ClerkClient.jwtExpiryMillis("not-a-jwt"))
        assertNull(ClerkClient.jwtExpiryMillis("head.!!!.sig"))
    }

    @Test
    fun apiErrorsKeepTheServersCodeAndReverifyWindow() {
        val body =
            """{"error":{"code":"reverify_required","message":"Confirm it's you.",""" +
                """"requestId":"req_1","reverifyWithinMinutes":10}}"""
        val problem = AccountApi.apiProblem(403, body)
        assertEquals("reverify_required", problem.code)
        assertEquals(10, problem.reverifyWithinMinutes)
    }

    @Test
    fun anApiErrorWithoutABodyNamesTheStatus() {
        assertEquals("The accounts server answered 503.", AccountApi.apiProblem(503, "").message)
    }

    @Test
    fun anEmptySuccessReadsAsAnEmptyObject() {
        assertEquals("{}", AccountApi.readAnswer(204, "", JsonElement.serializer()).toString())
    }

    @Test
    fun hostCodesKeepOnlyAsciiLettersDigitsAndDashes() {
        assertEquals("BCDF-GHJK", HostSignInRequest.codeOf(" bcdf-ghjk\n"))
        assertEquals("AB", HostSignInRequest.codeOf("aéb٣"))
    }
}
