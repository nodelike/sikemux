use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[test]
fn the_sign_in_page_is_read_from_the_cli_output() {
    assert_eq!(
        first_url("If your browser didn't open automatically, copy this URL manually: https://claude.ai/oauth/authorize?code=true&x=1."),
        Some("https://claude.ai/oauth/authorize?code=true&x=1")
    );
    assert_eq!(first_url("Starting local login server"), None);
}

#[test]
fn loopback_callback_accepts_only_loopback_http_with_port() {
    assert_eq!(
        loopback_callback("https://accounts.google.com/o/oauth2/auth?redirect_uri=http%3A%2F%2F127.0.0.1%3A51234%2Foauth2callback&state=abc"),
        Some((51234, "/oauth2callback".to_owned()))
    );
    assert_eq!(
        loopback_callback("https://claude.ai/oauth/authorize?redirect_uri=http%3A%2F%2Flocalhost%3A44112%2Fcallback"),
        Some((44112, "/callback".to_owned()))
    );
    assert_eq!(
        loopback_callback(
            "https://claude.ai/oauth/authorize?redirect_uri=https%3A%2F%2Fevil.example%2Fcallback"
        ),
        None
    );
    assert_eq!(
        loopback_callback("https://claude.ai/oauth/authorize?redirect_uri=http%3A%2F%2F169.254.169.254%3A80%2Flatest"),
        None
    );
    assert_eq!(
        loopback_callback("https://claude.ai/oauth/authorize?redirect_uri=http%3A%2F%2Fuser%40localhost%3A8080%2Fcb"),
        None
    );
    assert_eq!(
        loopback_callback(
            "https://claude.ai/oauth/authorize?redirect_uri=http%3A%2F%2Flocalhost%2Fcb"
        ),
        None
    );
}

#[test]
fn device_user_code_extracts_codex_and_grok_codes() {
    assert_eq!(
        device_user_code("Enter this one-time code: \u{1b}[1mABCD-12345\u{1b}[0m"),
        Some("ABCD-12345".to_owned())
    );
    assert_eq!(
        device_user_code("Code: WXYZ-9876"),
        Some("WXYZ-9876".to_owned())
    );
    assert_eq!(
        device_user_code("Open https://auth.openai.com/codex/device"),
        None
    );
}

#[tokio::test]
async fn relay_callback_enforces_single_use_expiry_path_and_loopback() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 1024];
        let n = socket.read(&mut buf).await.unwrap();
        let req = String::from_utf8_lossy(&buf[..n]).into_owned();
        let resp =
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 10\r\n\r\nSigned in!";
        socket.write_all(resp.as_bytes()).await.unwrap();
        req
    });

    let id = uuid::Uuid::new_v4();
    let expired_id = uuid::Uuid::new_v4();
    let (_, ended_a) = watch::channel(None);
    let (_, ended_b) = watch::channel(None);
    let key_a = format!("test-relay-{id}");
    let key_b = format!("test-relay-expired-{expired_id}");
    {
        let mut map = sign_ins();
        map.insert(
            key_a.clone(),
            SignIn {
                id,
                input: None,
                stop: None,
                page: None,
                callback: Some(CallbackTarget {
                    port,
                    path: "/callback".to_owned(),
                    expires_at: Instant::now() + Duration::from_secs(60),
                    used: false,
                }),
                by_code: false,
                ended: ended_a,
            },
        );
        map.insert(
            key_b.clone(),
            SignIn {
                id: expired_id,
                input: None,
                stop: None,
                page: None,
                callback: Some(CallbackTarget {
                    port,
                    path: "/callback".to_owned(),
                    expires_at: Instant::now() - Duration::from_secs(1),
                    used: false,
                }),
                by_code: false,
                ended: ended_b,
            },
        );
    }

    // Wrong path rejected
    let wrong_path = relay_callback(RelayCallback {
        sign_in_id: id.to_string(),
        path: "/other".to_owned(),
        query: "code=123".to_owned(),
    })
    .await;
    assert!(wrong_path.is_err());

    // Traversal path rejected
    let traversal = relay_callback(RelayCallback {
        sign_in_id: id.to_string(),
        path: "/../callback".to_owned(),
        query: "code=123".to_owned(),
    })
    .await;
    assert!(traversal.is_err());

    // Expired relay rejected
    let expired = relay_callback(RelayCallback {
        sign_in_id: expired_id.to_string(),
        path: "/callback".to_owned(),
        query: "code=123".to_owned(),
    })
    .await;
    assert!(expired.is_err());

    // Valid single-use relay succeeds
    let ok = relay_callback(RelayCallback {
        sign_in_id: id.to_string(),
        path: "/callback".to_owned(),
        query: "code=abc&state=xyz".to_owned(),
    })
    .await
    .unwrap();
    assert_eq!(ok.status, 200);
    assert_eq!(ok.body, "Signed in!");
    let received = server.await.unwrap();
    assert!(received.starts_with("GET /callback?code=abc&state=xyz HTTP/1.1"));

    // Replay rejected (single-use)
    let replay = relay_callback(RelayCallback {
        sign_in_id: id.to_string(),
        path: "/callback".to_owned(),
        query: "code=abc&state=xyz".to_owned(),
    })
    .await;
    assert!(replay.is_err());

    let mut map = sign_ins();
    map.remove(&key_a);
    map.remove(&key_b);
}
