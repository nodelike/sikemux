package com.nodelike.sikemux.core

import androidx.compose.runtime.Immutable
import java.util.Locale

private const val FIVE_HOUR_MINUTES = 300L
private const val WEEK_MINUTES = 10_080L
private const val FULL_PERCENT = 100.0

private val inactiveReasons =
    mapOf(
        "Subscription payment is past due" to "Past due",
        "Subscription has ended" to "Subscription ended",
        "Account needs Google verification" to "Unverified",
        "Account has no valid license" to "No license",
    )

/** What one limit says now. */
@Immutable
sealed interface LimitReading {
    @Immutable
    data class Used(
        val percent: Double,
        val refillsAtMs: Long?,
    ) : LimitReading

    /** Its clock ran out and the host is reading it again. */
    data object Refilling : LimitReading

    /** Its clock ran out and nothing has been read since, so its number means nothing. */
    @Immutable
    data class Old(
        val age: String,
    ) : LimitReading
}

/** A limit beside the plan's own session and week, a model's two together. */
@Immutable
data class LimitScope(
    val name: String,
    val session: UsageWindow? = null,
    val week: UsageWindow? = null,
)

/** One account's plan, as the limits sheet draws it. */
@Immutable
data class LimitAccount(
    val core: String,
    /** Whether this phone may spend the account's resets. */
    val canReset: Boolean,
    val usage: AccountUsage,
    /** Whether new chats of its agent start on it. */
    val startsHere: Boolean = false,
) {
    val id: String = "$core|${usage.launcher}|${usage.label}|${usage.email.orEmpty()}"
    val provider: String = usage.provider.trim().lowercase(Locale.US)
    val agent: String = agentDisplayName(provider)

    private val windows: List<UsageWindow> = usage.usage?.windows.orEmpty()
    val session: UsageWindow? = windows.firstOrNull { it.windowMinutes == FIVE_HOUR_MINUTES && it.scope == null }
    val week: UsageWindow? = windows.firstOrNull { it.windowMinutes == WEEK_MINUTES && it.scope == null }
    val scopes: List<LimitScope> = scopesOf(windows.filter { it != session && it != week })
    val hasLimits: Boolean = usage.signedIn && windows.isNotEmpty()
    val resets: List<ResetKind> = if (usage.signedIn) usage.usage?.resets?.kinds.orEmpty() else emptyList()

    /** The email it is signed in with, masked, else the name that tells it from its agent's other accounts. */
    val signIn: String? =
        stripAgentName(usage.label, provider).let { name ->
            val email = usage.email ?: name.takeIf { "@" in it }
            when {
                email != null -> maskedEmail(email)
                name.isEmpty() || name.equals(agent, ignoreCase = true) -> null
                else -> name
            }
        }

    /** Whether its plan is what stops it, which the person has to put right. */
    val isInactive: Boolean = usage.usage?.unavailableReason in inactiveReasons

    /** Why an account has nothing to draw. */
    val nothing: String =
        when {
            !usage.signedIn -> "Signed out"
            usage.usage == null && usage.problem == null -> "Not read yet"
            isInactive -> inactiveReasons.getValue(usage.usage?.unavailableReason.orEmpty())
            usage.problem != null -> "Could not read"
            else -> "No plan limits"
        }

    fun reading(
        window: UsageWindow,
        nowMs: Long,
    ): LimitReading {
        val refills = parseResetAtMs(window.resetsAt)
        return when {
            refills == null || refills > nowMs ->
                LimitReading.Used(window.usedPercent.coerceIn(0.0, FULL_PERCENT), refills)
            isUsageStale(usage, nowMs) -> LimitReading.Old(usage.readAt?.let { formatAgeShort(it, nowMs) }.orEmpty())
            else -> LimitReading.Refilling
        }
    }

    /** How much of [window] is used now: nothing once it has started over. */
    fun used(
        window: UsageWindow,
        nowMs: Long,
    ): Double {
        val refills = parseResetAtMs(window.resetsAt)
        return if (refills != null && refills <= nowMs) 0.0 else window.usedPercent.coerceIn(0.0, FULL_PERCENT)
    }

    /** The limit a reset of [kind] refills, as it reads mid-sentence; none when it starts every used-up one over. */
    fun refilledBy(kind: ResetKind): String? {
        val window = kind.window?.let { label -> windows.firstOrNull { it.label == label } } ?: return null
        return window.scope ?: when (window.windowMinutes) {
            FIVE_HOUR_MINUTES -> "session"
            WEEK_MINUTES -> "week"
            else -> window.label
        }
    }
}

private fun scopesOf(windows: List<UsageWindow>): List<LimitScope> =
    windows.groupBy { it.scope ?: it.label }.map { (name, own) ->
        LimitScope(
            name = name,
            session = own.lastOrNull { it.windowMinutes == FIVE_HOUR_MINUTES },
            week = own.lastOrNull { it.windowMinutes != FIVE_HOUR_MINUTES },
        )
    }

private const val MASK_KEEPS = 3
private const val MASK_ENDS_FROM = 5

/** An email with its middle hidden, as the Mac shows it: enough to tell two accounts apart, never the whole address. */
fun maskedEmail(email: String): String {
    val local = email.substringBefore("@")
    val domain = email.substringAfter("@", missingDelimiterValue = "")
    val start = local.take(minOf(MASK_KEEPS, local.length / 2))
    val last = if (local.length >= MASK_ENDS_FROM) local.takeLast(1) else ""
    return if (domain.isEmpty()) "$start•••$last" else "$start•••$last@$domain"
}

/** The kind as the person says it: Weekly, Fable, Full. */
val ResetKind.shortName: String
    get() = label.removeSuffix(" reset").let { if (it == "5-hour") "Session" else it }
