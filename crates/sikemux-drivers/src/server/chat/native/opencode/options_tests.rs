use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[tokio::test]
async fn cold_start_waits_for_models_even_when_plugins_are_already_ready() {
    let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let model_calls = Arc::new(AtomicUsize::new(0));
    let served_calls = model_calls.clone();

    let server = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let calls = served_calls.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let Ok(read) = socket.read(&mut buf).await else {
                    return;
                };
                let request = String::from_utf8_lossy(buf.get(..read).unwrap_or_default());
                let path = request
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                let body = match path {
                    "/api/plugin" => json!({ "data": [{ "id": "opencode-free" }] }),
                    "/api/model" => {
                        if calls.fetch_add(1, Ordering::SeqCst) < 2 {
                            json!({ "data": [] })
                        } else {
                            json!({
                                "data": [{
                                    "id": "gpt-5-free",
                                    "providerID": "opencode",
                                    "name": "GPT-5 Free",
                                    "enabled": true,
                                }]
                            })
                        }
                    }
                    "/api/model/default" => json!({
                        "data": {
                            "id": "gpt-5-free",
                            "providerID": "opencode",
                            "enabled": true,
                        }
                    }),
                    "/api/agent" => json!({
                        "data": [{
                            "id": "build",
                            "name": "Build",
                            "mode": "primary",
                        }]
                    }),
                    _ => json!({ "data": [] }),
                }
                .to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });

    let client = Client::new(
        format!("http://{addr}"),
        "test-password".to_owned(),
        Path::new("/tmp"),
    );
    let catalog = Catalog::read(&client).await.unwrap();
    server.abort();

    assert_eq!(catalog.model(None), "opencode/gpt-5-free");
    assert!(model_calls.load(Ordering::SeqCst) >= 3);
}

#[tokio::test]
async fn cold_start_retries_transient_transport_error_on_model_probe() {
    let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let attempts = Arc::new(AtomicUsize::new(0));
    let served_attempts = attempts.clone();

    let server = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let attempts = served_attempts.clone();
            tokio::spawn(async move {
                if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                    drop(socket);
                    return;
                }
                let mut buf = [0u8; 4096];
                let Ok(read) = socket.read(&mut buf).await else {
                    return;
                };
                let request = String::from_utf8_lossy(buf.get(..read).unwrap_or_default());
                let path = request
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                let body = match path {
                    "/api/model" => json!({
                        "data": [{
                            "id": "gpt-5-free",
                            "providerID": "opencode",
                            "name": "GPT-5 Free",
                            "enabled": true,
                        }]
                    }),
                    "/api/model/default" => json!({
                        "data": {
                            "id": "gpt-5-free",
                            "providerID": "opencode",
                            "enabled": true,
                        }
                    }),
                    "/api/agent" => json!({
                        "data": [{
                            "id": "build",
                            "name": "Build",
                            "mode": "primary",
                        }]
                    }),
                    _ => json!({ "data": [] }),
                }
                .to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });

    let client = Client::new(
        format!("http://{addr}"),
        "test-password".to_owned(),
        Path::new("/tmp"),
    );
    let catalog = Catalog::read(&client).await.unwrap();
    server.abort();

    assert_eq!(catalog.model(None), "opencode/gpt-5-free");
    assert!(attempts.load(Ordering::SeqCst) >= 2);
}

#[tokio::test]
async fn cold_start_waits_past_a_brief_list_of_every_known_model() {
    let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let model_calls = Arc::new(AtomicUsize::new(0));
    let served_calls = model_calls.clone();

    let server = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let calls = served_calls.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let Ok(read) = socket.read(&mut buf).await else {
                    return;
                };
                let request = String::from_utf8_lossy(buf.get(..read).unwrap_or_default());
                let path = request
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                let body = match path {
                    "/api/model" if calls.fetch_add(1, Ordering::SeqCst) == 0 => json!({
                        "data": [{
                            "id": "claude-fable-5",
                            "providerID": "302ai",
                            "name": "Claude Fable 5",
                            "enabled": true,
                        }]
                    }),
                    "/api/model" => json!({
                        "data": [{
                            "id": "qwen3:30b",
                            "providerID": "ollama",
                            "name": "Qwen3 30B",
                            "enabled": true,
                        }]
                    }),
                    _ => json!({ "data": [] }),
                }
                .to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });

    let client = Client::new(
        format!("http://{addr}"),
        "test-password".to_owned(),
        Path::new("/tmp"),
    );
    let catalog = Catalog::read(&client).await.unwrap();
    server.abort();

    assert_eq!(catalog.model(None), "ollama/qwen3:30b");
}
