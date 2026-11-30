package com.nodelike.sikemux.auth

enum class CodePurpose { Trust, Verify, Reset }

sealed interface SignInStep {
    data object Email : SignInStep

    data object Password : SignInStep

    data object Create : SignInStep

    data class Code(
        val purpose: CodePurpose,
    ) : SignInStep

    data object NewPassword : SignInStep
}

// Each step's Clerk calls, as the web app makes them. A null next step means the person is signed in.
class EmailSignIn(
    private val store: AccountStore,
    private val demo: DemoAccount = DemoAccount(store.api),
) {
    private var signIn: ClerkSignIn? = null
    private var signUp: ClerkSignUp? = null
    private var email = ""

    fun reset() {
        signIn = null
        signUp = null
        email = ""
    }

    suspend fun submitEmail(typed: String): SignInStep {
        email = typed.trim()
        return try {
            signIn =
                store.clerk
                    .call("POST", SIGN_INS, mapOf("identifier" to email))
                    .decode(ClerkSignIn.serializer())
            SignInStep.Password
        } catch (problem: AccountProblem) {
            if (problem.code != IDENTIFIER_NOT_FOUND) throw problem
            SignInStep.Create
        }
    }

    suspend fun submitPassword(password: String): SignInStep? {
        if (demo.owns(email)) {
            val ticket = demo.ticket(email, password)
            val reply = store.clerk.call("POST", SIGN_INS, mapOf("strategy" to "ticket", "ticket" to ticket))
            val done = reply.decode(ClerkSignIn.serializer())
            signIn = done
            if (done.status != ClerkStatus.Complete) throw unsupported(UNSUPPORTED_SIGN_IN)
            finish(done.createdSessionId, reply.client)
            return null
        }
        step("attempt_first_factor", mapOf("strategy" to "password", "password" to password))
        return afterPassword()
    }

    suspend fun submitNewAccount(password: String): SignInStep {
        val made =
            store.clerk
                .call("POST", "v1/client/sign_ups", mapOf("email_address" to email, "password" to password))
                .decode(ClerkSignUp.serializer())
        signUp =
            store.clerk
                .call("POST", "v1/client/sign_ups/${made.id}/prepare_verification", mapOf("strategy" to "email_code"))
                .decode(ClerkSignUp.serializer())
        return SignInStep.Code(CodePurpose.Verify)
    }

    suspend fun forgot(): SignInStep {
        val strategy = "reset_password_email_code"
        val address = signIn?.supportedFirstFactors?.firstOrNull { it.strategy == strategy }?.emailAddressId
        step("prepare_first_factor", form(strategy, address))
        return SignInStep.Code(CodePurpose.Reset)
    }

    suspend fun submitNewPassword(password: String): SignInStep? {
        step("reset_password", mapOf("password" to password))
        return afterPassword()
    }

    suspend fun submitCode(
        purpose: CodePurpose,
        code: String,
    ): SignInStep? =
        when (purpose) {
            CodePurpose.Trust -> {
                val client = step("attempt_second_factor", mapOf("strategy" to "email_code", "code" to code))
                finish(signIn?.createdSessionId, client)
                null
            }
            CodePurpose.Reset -> {
                step("attempt_first_factor", mapOf("strategy" to "reset_password_email_code", "code" to code))
                SignInStep.NewPassword
            }
            CodePurpose.Verify -> {
                verify(code)
                null
            }
        }

    private suspend fun verify(code: String) {
        val id = signUp?.id ?: throw unsupported(UNSUPPORTED_SIGN_UP)
        val reply =
            store.clerk.call(
                "POST",
                "v1/client/sign_ups/$id/attempt_verification",
                mapOf("strategy" to "email_code", "code" to code),
            )
        val done = reply.decode(ClerkSignUp.serializer())
        signUp = done
        if (done.status != ClerkStatus.Complete) throw unsupported(UNSUPPORTED_SIGN_UP)
        finish(done.createdSessionId, reply.client)
    }

    private suspend fun afterPassword(): SignInStep? {
        val current = signIn ?: throw unsupported(UNSUPPORTED_SIGN_IN)
        return when (current.status) {
            ClerkStatus.Complete -> {
                finish(current.createdSessionId, null)
                null
            }
            ClerkStatus.NeedsClientTrust, ClerkStatus.NeedsSecondFactor -> {
                val factors = current.supportedSecondFactors.orEmpty()
                val address = factors.firstOrNull { it.strategy == EMAIL_CODE }?.emailAddressId
                step("prepare_second_factor", form(EMAIL_CODE, address))
                SignInStep.Code(CodePurpose.Trust)
            }
            else -> throw unsupported(UNSUPPORTED_SIGN_IN)
        }
    }

    private suspend fun step(
        action: String,
        form: Map<String, String>,
    ): ClerkClientState? {
        val id = signIn?.id ?: throw unsupported(UNSUPPORTED_SIGN_IN)
        val reply = store.clerk.call("POST", "$SIGN_INS/$id/$action", form)
        signIn = reply.decode(ClerkSignIn.serializer())
        return reply.client
    }

    private suspend fun finish(
        session: String?,
        client: ClerkClientState?,
    ) {
        store.activate(session ?: throw unsupported(UNSUPPORTED_SIGN_IN), client, "email")
    }

    private fun form(
        strategy: String,
        emailAddressId: String?,
    ): Map<String, String> =
        buildMap {
            put("strategy", strategy)
            emailAddressId?.let { put("email_address_id", it) }
        }

    private fun unsupported(message: String) = AccountProblem(null, null, message)

    private companion object {
        const val SIGN_INS = "v1/client/sign_ins"
        const val EMAIL_CODE = "email_code"
        const val IDENTIFIER_NOT_FOUND = "form_identifier_not_found"
        const val UNSUPPORTED_SIGN_IN =
            "This account needs a sign-in step the app does not do yet; sign in on the web first."
        const val UNSUPPORTED_SIGN_UP = "The account needs more than this app asks for; finish signing up on the web."
    }
}
