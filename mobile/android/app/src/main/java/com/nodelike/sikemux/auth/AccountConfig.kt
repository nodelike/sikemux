package com.nodelike.sikemux.auth

import com.nodelike.sikemux.core.AppConfig
import com.nodelike.sikemux.core.AuthConfig
import com.nodelike.sikemux.core.AuthMode
import com.nodelike.sikemux.core.OidcAuthConfig
import com.nodelike.sikemux.core.PushConfig
import com.nodelike.sikemux.core.ServerId
import java.util.Base64

data class AccountConfig(
    val clerkPublishableKey: String,
    val apiUrl: String,
    val scheme: String,
    val googleClientId: String,
    val appVersion: String,
    val serverId: ServerId = ServerId.CLOUD,
    val authMode: AuthMode = AuthMode.Clerk,
    val oidc: OidcAuthConfig? = null,
    val push: PushConfig = PushConfig(),
    val serverName: String? = null,
) {
    val clerkUrl: String = if (clerkPublishableKey.isBlank()) "" else clerkFrontendApi(clerkPublishableKey)
    val ssoCallback: String = "$scheme://sso-callback"
    val oidcCallback: String = "$scheme://auth/oidc/callback"
    val liveUrl: String = apiUrl.trimEnd('/').replaceFirst("http", "ws") + "/v1/live"

    fun secretKey(base: String): String = if (serverId.isCloud) base else "$base.${serverId.value}"

    companion object {
        fun forBuild(): AccountConfig =
            AccountConfig(
                clerkPublishableKey = AppConfig.clerkPublishableKey,
                apiUrl = AppConfig.apiUrl,
                scheme = AppConfig.urlScheme,
                googleClientId = if (AppConfig.isDev) DEV_GOOGLE_CLIENT else GOOGLE_CLIENT,
                appVersion = AppConfig.versionName,
                serverId = ServerId.CLOUD,
                authMode = AuthMode.Clerk,
                serverName = "Sikemux Cloud",
            )

        fun forServer(
            origin: String,
            authConfig: AuthConfig,
            scheme: String = AppConfig.urlScheme,
            appVersion: String = AppConfig.versionName,
            defaultCloudOrigin: String = AppConfig.apiUrl,
        ): AccountConfig {
            val canonical = ServerId.canonicalOrigin(origin) ?: origin.trimEnd('/')
            val serverId = ServerId.fromOrigin(canonical, defaultCloudOrigin) ?: ServerId.CLOUD
            val clerkKey =
                authConfig.clerk?.publishableKey?.takeIf { it.isNotBlank() }
                    ?: if (authConfig.effectiveAuthMode == AuthMode.Clerk && serverId.isCloud) {
                        AppConfig.clerkPublishableKey
                    } else {
                        ""
                    }
            return AccountConfig(
                clerkPublishableKey = clerkKey,
                apiUrl = canonical,
                scheme = scheme,
                googleClientId = if (AppConfig.isDev) DEV_GOOGLE_CLIENT else GOOGLE_CLIENT,
                appVersion = appVersion,
                serverId = serverId,
                authMode = authConfig.effectiveAuthMode,
                oidc = authConfig.oidc,
                push = authConfig.effectivePush,
                serverName = authConfig.serverName ?: if (serverId.isCloud) "Sikemux Cloud" else null,
            )
        }

        private const val GOOGLE_CLIENT = "225181228835-furfr1rb7o5uhghb4i1rn7vd0igh2g1i.apps.googleusercontent.com"
        private const val DEV_GOOGLE_CLIENT = "479341813252-grbmpsl75qg37pflcqagq5kmejhmso7m.apps.googleusercontent.com"

        fun clerkFrontendApi(publishableKey: String): String {
            val encoded = publishableKey.substringAfterLast('_')
            val host = String(Base64.getDecoder().decode(encoded), Charsets.UTF_8).trimEnd('$')
            return "https://$host"
        }
    }
}
