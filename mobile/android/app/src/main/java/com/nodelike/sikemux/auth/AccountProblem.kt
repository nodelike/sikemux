package com.nodelike.sikemux.auth

class AccountProblem(
    val status: Int?,
    val code: String?,
    override val message: String,
    val reverifyWithinMinutes: Int? = null,
    cause: Throwable? = null,
) : Exception(message, cause) {
    val unreachable: Boolean get() = status == null || status >= SERVER_ERROR

    val retryable: Boolean get() = unreachable || status == TOO_MANY_REQUESTS

    companion object {
        const val OFFLINE = "Can't reach Sikemux. Check the phone is online."
        const val SERVER_ERROR = 500
        const val TOO_MANY_REQUESTS = 429
        const val UNAUTHORIZED = 401
        const val NOT_FOUND = 404

        fun offline(cause: Throwable): AccountProblem = AccountProblem(null, null, OFFLINE, cause = cause)

        fun unreadable(cause: Throwable? = null): AccountProblem =
            AccountProblem(null, "decode", "Sikemux answered in a way this app can't read.", cause = cause)

        fun signInAgain(cause: Throwable? = null): AccountProblem =
            AccountProblem(UNAUTHORIZED, "unauthorized", "Sign in again.", cause = cause)
    }
}

class SignInCancelled : Exception("Sign-in was cancelled.")

class ReverifyCancelled : Exception("Confirming it's you was cancelled.")

class AccountDeleting(
    val deletesAt: String,
) : Exception("The account is being deleted.")

fun problemText(error: Throwable): String = error.message ?: "Something went wrong; try again."

object ApiCode {
    const val ADDRESS_PROVEN = "address_proven"
    const val DEVICE_PENDING_APPROVAL = "device_pending_approval"
    const val SAME_ACCOUNT = "same_account"
    const val UNAUTHORIZED = "unauthorized"
}
