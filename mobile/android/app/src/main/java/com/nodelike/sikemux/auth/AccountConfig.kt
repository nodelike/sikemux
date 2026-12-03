package com.nodelike.sikemux.auth

import com.nodelike.sikemux.core.AppConfig
import java.util.Base64

data class AccountConfig(
    val clerkPublishableKey: String,
    val apiUrl: String,
    val scheme: String,
    val googleClientId: String,
    val appVersion: String,
) {
    val clerkUrl: String = clerkFrontendApi(clerkPublishableKey)
    val ssoCallback: String = "$scheme://sso-callback"
    val liveUrl: String = apiUrl.replaceFirst("http", "ws") + "/v1/live"

    companion object {
        fun forBuild(): AccountConfig =
            AccountConfig(
                clerkPublishableKey = AppConfig.clerkPublishableKey,
                apiUrl = AppConfig.apiUrl,
                scheme = AppConfig.urlScheme,
                googleClientId = if (AppConfig.isDev) DEV_GOOGLE_CLIENT else GOOGLE_CLIENT,
                appVersion = AppConfig.versionName,
            )

        private const val GOOGLE_CLIENT = "225181228835-furfr1rb7o5uhghb4i1rn7vd0igh2g1i.apps.googleusercontent.com"
        private const val DEV_GOOGLE_CLIENT = "479341813252-grbmpsl75qg37pflcqagq5kmejhmso7m.apps.googleusercontent.com"

        fun clerkFrontendApi(publishableKey: String): String {
            val encoded = publishableKey.substringAfterLast('_')
            val host = String(Base64.getDecoder().decode(encoded), Charsets.UTF_8).trimEnd('$')
            return "https://$host"
        }
    }
}
