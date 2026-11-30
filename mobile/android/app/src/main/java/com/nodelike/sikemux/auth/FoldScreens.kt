package com.nodelike.sikemux.auth

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.ButtonKind
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import kotlinx.coroutines.launch

private const val ELSEWHERE = "Bring your accounts together at app.sikemux.com."

// What the signed-in account sees until the fold gate opens.
@Composable
fun FoldScreen(
    store: AccountStore,
    step: FoldStep,
    onDeleteAccount: () -> Unit,
) {
    when (step) {
        is FoldStep.Caught -> CatchScreen(store, step.caught, onDeleteAccount)
        is FoldStep.Confirm -> ConfirmFoldScreen(store, step.waiting)
    }
}

@Composable
fun Checking() {
    AuthScreen {
        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
            CircularProgressIndicator(color = SikemuxTheme.palette.secondary)
        }
    }
}

@Composable
private fun FoldPrompt(
    icon: ImageVector,
    title: String,
    address: String?,
    words: String,
    problem: String?,
    actions: @Composable ColumnScope.() -> Unit,
) {
    val palette = SikemuxTheme.palette
    AuthScreen {
        Spacer(Modifier.weight(1f))
        Prompt(icon, title) {
            address?.let {
                Text(
                    it,
                    style = SikemuxTheme.typography.body,
                    color = palette.ink,
                    modifier = Modifier.padding(top = SikemuxSpace.s2),
                )
            }
            Text(
                words,
                style = SikemuxTheme.typography.body,
                color = palette.secondary,
                textAlign = TextAlign.Center,
                modifier = Modifier.padding(top = SikemuxSpace.s3),
            )
            problem?.let { ProblemLine(it, centred = true) }
        }
        Spacer(Modifier.weight(1f))
        AuthActions(actions)
    }
}

private enum class CatchBusy { Start, Keep }

@Composable
private fun CatchScreen(
    store: AccountStore,
    caught: FoldCatch,
    onDeleteAccount: () -> Unit,
) {
    val recent = remember(store) { RecentSignIn(store, ELSEWHERE) }
    val verify by recent.verify.collectAsState()
    val scope = rememberCoroutineScope()
    var busy by remember { mutableStateOf<CatchBusy?>(null) }
    var problem by remember { mutableStateOf<String?>(null) }

    fun work(
        what: CatchBusy,
        step: suspend () -> Unit,
    ) {
        busy = what
        problem = null
        scope.launch { if (!attempt({ problem = it }, step)) busy = null }
    }

    val asked = verify
    when {
        caught.deletesAt != null -> RestoreAccountScreen(store, caught.deletesAt)
        asked != null -> ConfirmItsYou(recent, asked, "Use my account")
        else ->
            FoldPrompt(
                icon = if (caught.mustFold) PhoneIcons.Shield else PhoneIcons.User,
                title = caught.title.orEmpty(),
                address = caught.address,
                words = caught.words.orEmpty(),
                problem = problem,
            ) {
                ActionButton(
                    title = "Use my account",
                    onClick = {
                        work(CatchBusy.Start) { recent.run { store.startFold(caught.why ?: FoldWhy.Browser) } }
                    },
                    kind = ButtonKind.Primary,
                    busy = busy == CatchBusy.Start,
                    enabled = busy == null,
                )
                if (caught.mustFold) {
                    ActionButton(
                        title = "Sign out",
                        onClick = { scope.launch { store.signOutHere(confirmed = true) } },
                        enabled = busy == null,
                        leadingIcon = { Icon(PhoneIcons.LogOut, contentDescription = null) },
                    )
                    Text(
                        "Delete this account instead",
                        style = SikemuxTheme.typography.meta,
                        color = SikemuxTheme.palette.secondary,
                        textAlign = TextAlign.Center,
                        modifier =
                            Modifier
                                .fillMaxWidth()
                                .heightIn(min = 44.dp)
                                .clickable(enabled = busy == null, onClick = onDeleteAccount)
                                .padding(top = 12.dp),
                    )
                } else {
                    ActionButton(
                        title = "I'm new here",
                        onClick = { work(CatchBusy.Keep) { store.keepNewAccount() } },
                        busy = busy == CatchBusy.Keep,
                        enabled = busy == null,
                    )
                }
            }
    }
}

private sealed interface FoldRead {
    data object Loading : FoldRead

    data class Failed(
        val problem: String,
        val sameAccount: Boolean,
    ) : FoldRead

    data class Loaded(
        val preview: FoldPreview,
    ) : FoldRead

    data class Done(
        val title: String,
        val words: String,
    ) : FoldRead
}

@Composable
private fun ConfirmFoldScreen(
    store: AccountStore,
    waiting: FoldWaiting,
) {
    val recent = remember(store) { RecentSignIn(store, ELSEWHERE) }
    val verify by recent.verify.collectAsState()
    val scope = rememberCoroutineScope()
    var read by remember { mutableStateOf<FoldRead>(FoldRead.Loading) }
    var busy by remember { mutableStateOf(false) }
    var problem by remember { mutableStateOf<String?>(null) }

    LaunchedEffect(waiting) {
        read =
            try {
                FoldRead.Loaded(store.api.previewFold(waiting.id, waiting.secret))
            } catch (failed: AccountProblem) {
                if (failed.status == AccountProblem.NOT_FOUND) store.dropFold()
                FoldRead.Failed(problemText(failed), failed.code == ApiCode.SAME_ACCOUNT)
            }
    }

    fun cancel() {
        store.dropFold()
        store.askAgain()
    }

    fun bring(preview: FoldPreview) {
        busy = true
        problem = null
        scope.launch {
            val brought = attempt({ problem = it }) { recent.run { store.confirmFold(waiting) } }
            busy = false
            if (brought) read = FoldRead.Done(preview.doneTitle, preview.doneWords)
        }
    }

    val asked = verify
    if (asked != null) return ConfirmItsYou(recent, asked, "Bring it here")
    when (val current = read) {
        FoldRead.Loading -> Checking()
        is FoldRead.Failed ->
            PromptScreen(PhoneIcons.CircleAlert, "Nothing was brought over", current.problem) {
                if (current.sameAccount) {
                    ActionButton(
                        title = "Sign in with another account",
                        onClick = { scope.launch { store.signOutHere(confirmed = true) } },
                        kind = ButtonKind.Primary,
                    )
                    ActionButton(title = "Cancel", onClick = ::cancel)
                } else {
                    ActionButton(title = "Continue", onClick = ::cancel, kind = ButtonKind.Primary)
                }
            }
        is FoldRead.Done ->
            PromptScreen(PhoneIcons.CircleCheck, current.title, current.words) {
                ActionButton(title = "Continue", onClick = store::openFold, kind = ButtonKind.Primary)
            }
        is FoldRead.Loaded ->
            FoldPrompt(
                icon = PhoneIcons.Shield,
                title = current.preview.title,
                address = current.preview.address,
                words = current.preview.words,
                problem = problem,
            ) {
                ActionButton(
                    title = "Bring it here",
                    onClick = { bring(current.preview) },
                    kind = ButtonKind.Primary,
                    busy = busy,
                )
                ActionButton(title = "Cancel", onClick = ::cancel, enabled = !busy)
            }
    }
}
