package com.nodelike.sikemux.auth

import android.app.Activity
import android.net.Uri
import androidx.browser.customtabs.CustomTabsIntent
import androidx.compose.runtime.Stable
import androidx.credentials.CredentialManager
import androidx.credentials.CustomCredential
import androidx.credentials.GetCredentialRequest
import androidx.credentials.exceptions.GetCredentialCancellationException
import androidx.credentials.exceptions.GetCredentialException
import com.google.android.libraries.identity.googleid.GetSignInWithGoogleOption
import com.google.android.libraries.identity.googleid.GoogleIdTokenCredential
import com.google.android.libraries.identity.googleid.GoogleIdTokenParsingException
import kotlinx.coroutines.CompletableDeferred
import java.util.UUID

enum class SignInProvider(
    val strategy: String,
    val displayName: String,
) {
    Google("oauth_google", "Google"),
    GitHub("oauth_github", "GitHub"),
    Microsoft("oauth_microsoft", "Microsoft"),
    Apple("oauth_apple", "Apple"),
}

internal data class GoogleCredentialParams(
    val serverClientId: String,
    val nonce: String,
)

// Clerk refuses Google ID tokens without a nonce claim with 403 authorization_invalid.
internal fun googleCredentialParams(
    clientId: String,
    nonce: String = UUID.randomUUID().toString(),
): GoogleCredentialParams = GoogleCredentialParams(serverClientId = clientId, nonce = nonce)

internal fun isGoogleProviderFailure(message: String?): Boolean {
    if (message.isNullOrBlank()) return false
    return PLAY_SERVICES_STATUS_PREFIX.containsMatchIn(message) && !CANCELLED_BY_USER.containsMatchIn(message)
}

private val PLAY_SERVICES_STATUS_PREFIX = Regex("""^\s*(?:\[\d+]|\d+:)""")
private val CANCELLED_BY_USER = Regex("""cancell?ed by user""", RegexOption.IGNORE_CASE)

// Google signs in with the phone's own account sheet when it can; every other provider, and Google without
// the sheet, opens its page in a Custom Tab that hands back to `{scheme}://sso-callback`.
@Stable
class ProviderSignIn(
    private val store: AccountStore,
) {
    private var returned: CompletableDeferred<Uri>? = null

    suspend fun start(
        activity: Activity,
        provider: SignInProvider,
    ) {
        if (provider == SignInProvider.Google) {
            val token = googleToken(activity)
            if (token != null) return signInWithGoogleToken(token)
        }
        onTheWeb(activity, provider)
    }

    internal suspend fun signInWithGoogleToken(token: String) {
        val reply =
            try {
                store.clerk.call("POST", SIGN_INS, mapOf("strategy" to GOOGLE_TOKEN, "token" to token))
            } catch (problem: AccountProblem) {
                if (problem.code != EXTERNAL_ACCOUNT_NOT_FOUND) throw problem
                return completeSignUp(mapOf("strategy" to GOOGLE_TOKEN, "token" to token), SignInProvider.Google)
            }
        finish(reply.decode(ClerkSignIn.serializer()), reply.client, SignInProvider.Google)
    }

    // Called by the activity with every link it opens on; true when the link was a sign-in coming back.
    fun handBack(link: Uri): Boolean {
        if (link.toString().substringBefore('?') != store.config.ssoCallback) return false
        returned?.complete(link)
        return true
    }

    // Called when the activity comes back to the front, so closing the Custom Tab cancels the sign-in.
    fun resumed() {
        returned?.takeIf { !it.isCompleted }?.completeExceptionally(SignInCancelled())
    }

    private suspend fun googleToken(activity: Activity): String? {
        val clientId = store.config.googleClientId.takeIf { it.isNotBlank() } ?: return null
        val params = googleCredentialParams(clientId)
        val option =
            GetSignInWithGoogleOption
                .Builder(params.serverClientId)
                .setNonce(params.nonce)
                .build()
        val request = GetCredentialRequest.Builder().addCredentialOption(option).build()
        val credential =
            try {
                CredentialManager.create(activity).getCredential(activity, request).credential
            } catch (cancelled: GetCredentialCancellationException) {
                if (isGoogleProviderFailure(cancelled.message)) return null
                throw SignInCancelled().apply { initCause(cancelled) }
            } catch (ignored: GetCredentialException) {
                return null
            }
        if (credential !is CustomCredential ||
            credential.type != GoogleIdTokenCredential.TYPE_GOOGLE_ID_TOKEN_CREDENTIAL
        ) {
            return null
        }
        return try {
            GoogleIdTokenCredential.createFrom(credential.data).idToken
        } catch (ignored: GoogleIdTokenParsingException) {
            null
        }
    }

    private suspend fun onTheWeb(
        activity: Activity,
        provider: SignInProvider,
    ) {
        val started =
            store.clerk
                .call(
                    "POST",
                    SIGN_INS,
                    mapOf("strategy" to provider.strategy, "redirect_url" to store.config.ssoCallback),
                )
                .decode(ClerkSignIn.serializer())
        val page =
            started.firstFactorVerification?.externalVerificationRedirectUrl
                ?: throw AccountProblem(null, null, TRY_AGAIN)
        val back = CompletableDeferred<Uri>()
        returned = back
        val link =
            try {
                CustomTabsIntent.Builder().build().launchUrl(activity, Uri.parse(page))
                back.await()
            } finally {
                returned = null
            }
        val nonce = link.getQueryParameter("rotating_token_nonce")
        val reply = store.clerk.call("GET", "$SIGN_INS/${started.id}", nonce?.let { mapOf(NONCE to it) }.orEmpty())
        finish(reply.decode(ClerkSignIn.serializer()), reply.client, provider)
    }

    // Someone new to Sikemux comes back from the provider with nothing to sign in to yet, and the sign-in
    // becomes a new account.
    private suspend fun finish(
        signIn: ClerkSignIn,
        client: ClerkClientState?,
        provider: SignInProvider,
    ) {
        val session = signIn.createdSessionId
        if (signIn.status == ClerkStatus.Complete && session != null) {
            return store.activate(session, client, provider.displayName)
        }
        if (signIn.firstFactorVerification?.status != ClerkStatus.Transferable) {
            throw AccountProblem(null, null, UNSUPPORTED_SIGN_IN)
        }
        completeSignUp(mapOf("transfer" to "true"), provider)
    }

    private suspend fun completeSignUp(
        form: Map<String, String>,
        provider: SignInProvider,
    ) {
        val made = store.clerk.call("POST", SIGN_UPS, form)
        val created =
            made.decode(ClerkSignUp.serializer()).createdSessionId
                ?: throw AccountProblem(null, null, UNSUPPORTED_SIGN_UP)
        store.activate(created, made.client, provider.displayName)
    }

    private companion object {
        const val SIGN_INS = "v1/client/sign_ins"
        const val SIGN_UPS = "v1/client/sign_ups"
        const val GOOGLE_TOKEN = "google_one_tap"
        const val EXTERNAL_ACCOUNT_NOT_FOUND = "external_account_not_found"
        const val NONCE = "rotating_token_nonce"
        const val TRY_AGAIN = "Something went wrong; try again."
        const val UNSUPPORTED_SIGN_IN =
            "This account needs a sign-in step the app does not do yet; sign in on the web first."
        const val UNSUPPORTED_SIGN_UP = "The account needs more than this app asks for; finish signing up on the web."
    }
}
