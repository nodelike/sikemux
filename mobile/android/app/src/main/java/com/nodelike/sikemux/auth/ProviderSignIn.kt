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

enum class SignInProvider(
    val strategy: String,
) {
    Google("oauth_google"),
    GitHub("oauth_github"),
    Microsoft("oauth_microsoft"),
    Apple("oauth_apple"),
}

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
            if (token != null) {
                val reply = store.clerk.call("POST", SIGN_INS, mapOf("strategy" to GOOGLE_TOKEN, "token" to token))
                return finish(reply.decode(ClerkSignIn.serializer()), reply.client)
            }
        }
        onTheWeb(activity, provider.strategy)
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
        val request =
            GetCredentialRequest
                .Builder()
                .addCredentialOption(GetSignInWithGoogleOption.Builder(clientId).build())
                .build()
        val credential =
            try {
                CredentialManager.create(activity).getCredential(activity, request).credential
            } catch (cancelled: GetCredentialCancellationException) {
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
        strategy: String,
    ) {
        val started =
            store.clerk
                .call("POST", SIGN_INS, mapOf("strategy" to strategy, "redirect_url" to store.config.ssoCallback))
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
        finish(reply.decode(ClerkSignIn.serializer()), reply.client)
    }

    // Someone new to Sikemux comes back from the provider with nothing to sign in to yet, and the sign-in
    // becomes a new account.
    private suspend fun finish(
        signIn: ClerkSignIn,
        client: ClerkClientState?,
    ) {
        val session = signIn.createdSessionId
        if (signIn.status == ClerkStatus.Complete && session != null) return store.activate(session, client)
        if (signIn.firstFactorVerification?.status != ClerkStatus.Transferable) {
            throw AccountProblem(null, null, UNSUPPORTED_SIGN_IN)
        }
        val made = store.clerk.call("POST", "v1/client/sign_ups", mapOf("transfer" to "true"))
        val created =
            made.decode(ClerkSignUp.serializer()).createdSessionId
                ?: throw AccountProblem(null, null, UNSUPPORTED_SIGN_UP)
        store.activate(created, made.client)
    }

    private companion object {
        const val SIGN_INS = "v1/client/sign_ins"
        const val GOOGLE_TOKEN = "oauth_token_google"
        const val NONCE = "rotating_token_nonce"
        const val TRY_AGAIN = "Something went wrong; try again."
        const val UNSUPPORTED_SIGN_IN =
            "This account needs a sign-in step the app does not do yet; sign in on the web first."
        const val UNSUPPORTED_SIGN_UP = "The account needs more than this app asks for; finish signing up on the web."
    }
}
