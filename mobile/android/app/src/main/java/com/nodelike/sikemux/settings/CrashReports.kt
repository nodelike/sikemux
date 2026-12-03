package com.nodelike.sikemux.settings

import android.content.Context
import androidx.compose.runtime.Stable
import com.nodelike.sikemux.BuildConfig
import io.sentry.Breadcrumb
import io.sentry.Sentry
import io.sentry.SentryOptions
import io.sentry.android.core.SentryAndroid
import io.sentry.protocol.User
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import java.io.File
import java.security.MessageDigest

/**
 * Crash reports to Sentry, only from builds the release workflows make and only while the person has not turned them
 * off. Nothing in a report names the person: no address, no account id, nothing they typed.
 */
@Stable
class CrashReports(private val context: Context) {
    private val declined = File(context.filesDir, "crash-reports-off")
    private val mutableShared = MutableStateFlow(!declined.exists())
    val shared: StateFlow<Boolean> = mutableShared.asStateFlow()

    /** Whether this build sends reports at all, so settings only offers the switch where it does something. */
    val offered: Boolean get() = REPORTING

    fun start() {
        if (!REPORTING) return
        if (shared.value) begin() else forget()
    }

    fun share(next: Boolean) {
        mutableShared.value = next
        if (!REPORTING) return
        if (next) {
            declined.delete()
            begin()
        } else {
            declined.createNewFile()
            Sentry.close()
            forget()
        }
    }

    /** Tags reports with the account the way the desktop's usage ping does: a hash, never the id itself. */
    fun account(userId: String?) {
        if (!REPORTING || !Sentry.isEnabled()) return
        Sentry.setUser(
            User().apply {
                ipAddress = NO_IP
                id = userId?.let { hashed("sikemux-usage|$it") }
            },
        )
    }

    private fun begin() {
        SentryAndroid.init(context) { options ->
            options.dsn = DSN
            options.release =
                BuildConfig.SENTRY_RELEASE.ifEmpty {
                    "sikemux-mobile@${BuildConfig.VERSION_NAME}+${BuildConfig.VERSION_CODE}"
                }
            BuildConfig.SENTRY_PROGUARD_UUID.takeIf { it.isNotEmpty() }?.let { options.proguardUuid = it }
            options.environment = "production"
            options.isSendDefaultPii = false
            options.tracesSampleRate = TRACES
            options.isAttachScreenshot = false
            options.isAttachViewHierarchy = false
            options.isEnableUserInteractionBreadcrumbs = false
            options.beforeBreadcrumb = SentryOptions.BeforeBreadcrumbCallback { breadcrumb, _ -> kept(breadcrumb) }
            options.setTag("channel", BuildConfig.CHANNEL.ifEmpty { "none" })
            options.setTag("commit", BuildConfig.COMMIT.ifEmpty { "none" })
        }
        Sentry.setUser(User().apply { ipAddress = NO_IP })
    }

    /** Drops the reports Sentry keeps for when the phone is online again. */
    fun forget() {
        File(context.cacheDir, "sentry").deleteRecursively()
    }

    private companion object {
        const val DSN =
            "https://76804485378be914417f459fe482c276@o4512409824919552.ingest.de.sentry.io/" + "4512409866076240"
        val REPORTING = !BuildConfig.DEBUG && BuildConfig.CRASH_REPORTS
        const val TRACES = 0.05

        /** Sentry works out a city from the sender's address unless the event names one. */
        const val NO_IP = "0.0.0.0"

        /** Console lines and touched labels can hold what the person typed or read. */
        val DROPPED = setOf("console", "touch", "ui.click")

        fun kept(breadcrumb: Breadcrumb): Breadcrumb? {
            if (breadcrumb.category in DROPPED) return null
            (
                breadcrumb.getData(
                    "url",
                ) as? String
            )?.let { breadcrumb.setData("url", it.substringBefore('?').substringBefore('#')) }
            return breadcrumb
        }

        fun hashed(text: String): String =
            MessageDigest.getInstance("SHA-256").digest(text.toByteArray()).joinToString("") { "%02x".format(it) }
    }
}
