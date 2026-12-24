package com.nodelike.sikemux.auth

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme

enum class GlyphTone { Neutral, Danger }

@Composable
fun AuthScreen(
    onBack: (() -> Unit)? = null,
    content: @Composable ColumnScope.() -> Unit,
) {
    Column(
        modifier =
            Modifier
                .fillMaxSize()
                .background(SikemuxTheme.palette.ground)
                .systemBarsPadding()
                .imePadding(),
    ) {
        if (onBack != null) {
            IconActionButton(
                onClick = onBack,
                contentDescription = "Back",
                modifier = Modifier.padding(start = SikemuxSpace.s1, top = SikemuxSpace.s1),
            ) {
                Icon(PhoneIcons.Back, contentDescription = null, modifier = Modifier.size(20.dp))
            }
        }
        content()
    }
}

@Composable
fun PromptGlyph(
    icon: ImageVector,
    tone: GlyphTone = GlyphTone.Neutral,
) {
    val palette = SikemuxTheme.palette
    Box(
        contentAlignment = Alignment.Center,
        modifier =
            Modifier
                .size(56.dp)
                .background(palette.raised, CircleShape)
                .border(1.dp, palette.border, CircleShape),
    ) {
        Icon(
            icon,
            contentDescription = null,
            tint = if (tone == GlyphTone.Danger) palette.danger else palette.ink,
            modifier = Modifier.size(24.dp),
        )
    }
}

@Composable
fun Prompt(
    icon: ImageVector,
    title: String,
    detail: String? = null,
    tone: GlyphTone = GlyphTone.Neutral,
    content: @Composable ColumnScope.() -> Unit = {},
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        modifier = Modifier.fillMaxWidth().padding(horizontal = 28.dp).padding(top = 32.dp),
    ) {
        PromptGlyph(icon, tone)
        Text(
            title,
            style = typography.ui(22f, FontWeight.SemiBold).copy(letterSpacing = (-0.7).sp),
            color = palette.ink,
            textAlign = TextAlign.Center,
            modifier = Modifier.padding(top = SikemuxSpace.s5),
        )
        if (detail != null) {
            Text(
                detail,
                style = typography.body,
                color = palette.secondary,
                textAlign = TextAlign.Center,
                modifier = Modifier.padding(top = SikemuxSpace.s2),
            )
        }
        content()
    }
}

@Composable
fun PromptScreen(
    icon: ImageVector,
    title: String,
    detail: String? = null,
    onBack: (() -> Unit)? = null,
    tone: GlyphTone = GlyphTone.Neutral,
    actions: @Composable ColumnScope.() -> Unit,
) {
    AuthScreen(onBack) {
        Spacer(Modifier.weight(1f))
        Prompt(icon, title, detail, tone)
        Spacer(Modifier.weight(1f))
        AuthActions(actions)
    }
}

@Composable
fun AuthActions(actions: @Composable ColumnScope.() -> Unit) {
    Column(
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier = Modifier.fillMaxWidth().padding(horizontal = SikemuxSpace.s4).padding(bottom = SikemuxSpace.s4),
        content = actions,
    )
}

@Composable
fun ProblemLine(
    text: String,
    centred: Boolean = false,
) {
    Text(
        text,
        style = SikemuxTheme.typography.meta,
        color = SikemuxTheme.palette.danger,
        textAlign = if (centred) TextAlign.Center else TextAlign.Start,
        modifier = Modifier.fillMaxWidth().padding(top = SikemuxSpace.s1),
    )
}

@Composable
fun AuthField(
    value: String,
    onValueChange: (String) -> Unit,
    placeholder: String,
    modifier: Modifier = Modifier,
    icon: ImageVector? = null,
    keyboard: KeyboardOptions = KeyboardOptions.Default,
    onDone: () -> Unit = {},
    enabled: Boolean = true,
    autoFocus: Boolean = false,
    secret: Boolean = false,
    textStyle: TextStyle = SikemuxTheme.typography.body,
    roomy: Boolean = false,
) {
    val palette = SikemuxTheme.palette
    val focus = remember { FocusRequester() }
    var focused by remember { mutableStateOf(false) }
    var shown by rememberSaveable { mutableStateOf(false) }
    val shape = RoundedCornerShape(if (roomy) 13.dp else SikemuxRadius.row)
    val border =
        when {
            !roomy -> palette.border
            focused -> palette.accent
            else -> palette.borderStrong
        }
    if (autoFocus) LaunchedEffect(Unit) { focus.requestFocus() }
    BasicTextField(
        value = value,
        onValueChange = onValueChange,
        enabled = enabled,
        singleLine = true,
        textStyle = textStyle.copy(color = palette.ink),
        cursorBrush = SolidColor(palette.accent),
        keyboardOptions = keyboard,
        keyboardActions = KeyboardActions { onDone() },
        visualTransformation = if (secret && !shown) PasswordVisualTransformation() else VisualTransformation.None,
        modifier = modifier.fillMaxWidth().focusRequester(focus).onFocusChanged { focused = it.isFocused },
        decorationBox = { field ->
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
                modifier =
                    Modifier
                        .heightIn(min = if (roomy) 52.dp else 50.dp)
                        .background(palette.raised, shape)
                        .border(1.dp, border, shape)
                        .padding(horizontal = SikemuxSpace.s3h),
            ) {
                icon?.let {
                    Icon(it, contentDescription = null, tint = palette.tertiary, modifier = Modifier.size(18.dp))
                }
                Box(Modifier.weight(1f)) {
                    if (value.isEmpty()) Text(placeholder, style = textStyle, color = palette.tertiary)
                    field()
                }
                if (secret) {
                    IconActionButton(
                        onClick = { shown = !shown },
                        contentDescription = if (shown) "Hide password" else "Show password",
                    ) {
                        Icon(if (shown) PhoneIcons.EyeOff else PhoneIcons.Eye, null, modifier = Modifier.size(18.dp))
                    }
                }
            }
        },
    )
}

@Composable
fun PasswordField(
    value: String,
    onValueChange: (String) -> Unit,
    onDone: () -> Unit,
    enabled: Boolean = true,
    placeholder: String = "Password",
) {
    AuthField(
        value = value,
        onValueChange = onValueChange,
        placeholder = placeholder,
        icon = PhoneIcons.Lock,
        keyboard = KeyboardOptions(keyboardType = KeyboardType.Password, imeAction = ImeAction.Go),
        onDone = onDone,
        enabled = enabled,
        autoFocus = true,
        secret = true,
    )
}

// Runs one step of a screen: false when it failed or the person backed out, with the problem shown for a failure.
suspend fun attempt(
    onProblem: (String) -> Unit,
    work: suspend () -> Unit,
): Boolean =
    try {
        work()
        true
    } catch (ignored: SignInCancelled) {
        false
    } catch (ignored: ReverifyCancelled) {
        false
    } catch (problem: AccountProblem) {
        onProblem(problemText(problem))
        false
    }
