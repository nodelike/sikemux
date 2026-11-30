use super::CoreResult;

/// Whether the person answers this core's signing requests in its own window: on Windows
/// when the core runs at High, so none of the person's other programs can answer for them.
#[cfg(windows)]
pub fn asks_in_window() -> bool {
    use std::sync::OnceLock;

    use sikemux_trust::{Integrity, Token};

    static HIGH: OnceLock<bool> = OnceLock::new();
    *HIGH.get_or_init(|| matches!(Token::own_integrity(), Ok(Integrity::High)))
}

#[cfg(not(windows))]
pub fn asks_in_window() -> bool {
    false
}

pub(super) async fn confirmed(what: &str) -> CoreResult<()> {
    if !asks_in_window() {
        return Ok(());
    }
    said(
        answered(
            "Confirm in Sikemux",
            what,
            None,
            "Do you want to allow this?",
            "Allow",
            "No",
        )
        .await?,
    )
}

pub(super) fn said(yes: bool) -> CoreResult<()> {
    match yes {
        true => Ok(()),
        false => Err(super::CoreError::from("you said no in Sikemux's window")),
    }
}

/// Shows `secret` in this core's own window, and whether the person said they kept it. Only a
/// core that asks in its window may show one.
pub async fn secret_kept(what: &str, secret: &str) -> CoreResult<bool> {
    if !asks_in_window() {
        return Err(super::CoreError::from(
            "this computer has no window of the core's own to show it in",
        ));
    }
    answered(
        "Vault recovery key",
        what,
        Some(secret),
        "Have you saved it?",
        "Yes, saved",
        "Not yet",
    )
    .await
}

#[cfg(windows)]
async fn answered(
    title: &str,
    body: &str,
    secret: Option<&str>,
    question: &str,
    yes: &str,
    no: &str,
) -> CoreResult<bool> {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::{blocking, CoreError};

    static OPEN: AtomicBool = AtomicBool::new(false);
    if OPEN.swap(true, Ordering::AcqRel) {
        return Err(CoreError::from(
            "another request is waiting for your answer in Sikemux's window",
        ));
    }
    let title = title.to_owned();
    let body = body.to_owned();
    let secret = secret.map(str::to_owned);
    let question = question.to_owned();
    let yes = yes.to_owned();
    let no = no.to_owned();
    let answered = blocking(move || {
        sikemux_trust::confirm(&sikemux_trust::Prompt {
            title: &title,
            body: &body,
            secret: secret.as_deref(),
            question: &question,
            yes: &yes,
            no: &no,
        })
        .map_err(|error| CoreError::from(error.to_string()))
    })
    .await;
    OPEN.store(false, Ordering::Release);
    answered
}

#[cfg(not(windows))]
async fn answered(
    _title: &str,
    _body: &str,
    _secret: Option<&str>,
    _question: &str,
    _yes: &str,
    _no: &str,
) -> CoreResult<bool> {
    Err(super::CoreError::from(
        "this computer has no window of the core's own to ask in",
    ))
}
