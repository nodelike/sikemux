use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use serde_json::json;
use sikemux_process::sync::Locked;
use sikemux_view::tailscale::{LinkedTailnetPeer, TailnetPeer, TailscaleState};
use sikemux_wire::protocol::BuildIdentity;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
#[cfg(unix)]
use tokio::net::UnixListener;
use tokio::sync::mpsc;

use crate::server::hosts::machine::{HostStatus, TailnetIdParams};
use crate::server::parts::{PartCore, Parts};
use crate::server::remote::{AdmittedBy, StoredLink};
use crate::server::remote_state::RemoteParts;
use crate::server::{Core, ServerCore};

use super::localapi::{discover_endpoints, fetch_status, open_watch_bus, DiscoveryPaths, Endpoint};
use super::status::parse_status;
use super::{build_view, view, watch_loop_with, WatchTimings};

fn sample_status_json() -> Vec<u8> {
    json!({
        "Version": "1.82.0",
        "BackendState": "Running",
        "CurrentTailnet": {
            "Name": "person@example.com",
            "MagicDNSSuffix": "tail1234.ts.net",
            "MagicDNSEnabled": true
        },
        "Self": {
            "ID": "nSelf001",
            "HostName": "my-mac",
            "DNSName": "my-mac.tail1234.ts.net.",
            "OS": "macOS",
            "Online": true,
            "UserID": 12345
        },
        "Peer": {
            "key-linux-online": {
                "ID": "nPeerLinux",
                "HostName": "build-box",
                "DNSName": "build-box.tail1234.ts.net.",
                "OS": "linux",
                "Online": true,
                "TailscaleIPs": ["100.64.0.2"]
            },
            "key-macos-offline": {
                "ID": "nPeerMac",
                "HostName": "studio",
                "DNSName": "studio.tail1234.ts.net.",
                "OS": "darwin",
                "Online": false,
                "TailscaleIPs": ["100.64.0.3"]
            },
            "key-ios": {
                "ID": "nPeerIos",
                "HostName": "iphone",
                "DNSName": "iphone.tail1234.ts.net.",
                "OS": "iOS",
                "Online": true
            },
            "key-android": {
                "ID": "nPeerAndroid",
                "HostName": "pixel",
                "DNSName": "pixel.tail1234.ts.net.",
                "OS": "android",
                "Online": true
            },
            "key-windows": {
                "ID": "nPeerWin",
                "HostName": "gaming-pc",
                "DNSName": "gaming-pc.tail1234.ts.net.",
                "OS": "windows",
                "Online": true
            },
            "key-self-dup": {
                "ID": "nSelf001",
                "HostName": "my-mac",
                "DNSName": "my-mac.tail1234.ts.net.",
                "OS": "macOS",
                "Online": true
            }
        },
        "User": {
            "12345": {
                "LoginName": "person@example.com",
                "DisplayName": "Person Example"
            }
        }
    })
    .to_string()
    .into_bytes()
}

#[test]
fn parse_status_filters_os_excludes_self_and_never_exposes_login() {
    let snapshot = parse_status(&sample_status_json()).expect("parse status");
    assert_eq!(snapshot.state, TailscaleState::Connected);
    assert_eq!(snapshot.tailnet.as_deref(), Some("tail1234.ts.net"));
    assert_eq!(snapshot.own_node_id.as_deref(), Some("nSelf001"));
    assert_eq!(
        snapshot.peers,
        vec![
            TailnetPeer {
                id: "nPeerLinux".into(),
                name: "build-box".into(),
                dns_name: "build-box.tail1234.ts.net".into(),
                os: "linux".into(),
                online: true,
            },
            TailnetPeer {
                id: "nPeerMac".into(),
                name: "studio".into(),
                dns_name: "studio.tail1234.ts.net".into(),
                os: "macos".into(),
                online: false,
            },
        ]
    );

    // Reject email-like suffix and fall back to Self.DNSName suffix.
    let email_suffix = json!({
        "BackendState": "Running",
        "CurrentTailnet": {
            "Name": "alice@example.com",
            "MagicDNSSuffix": "alice@example.com"
        },
        "Self": {
            "ID": "nSelf001",
            "DNSName": "laptop.tail9999.ts.net.",
            "OS": "macOS"
        },
        "Peer": null
    })
    .to_string();
    let parsed = parse_status(email_suffix.as_bytes()).expect("parse email suffix fallback");
    assert_eq!(parsed.tailnet.as_deref(), Some("tail9999.ts.net"));
    assert!(parsed.peers.is_empty());
}

#[test]
fn parse_status_maps_signed_out_and_missing_magic_dns_fallback() {
    for state in [
        "NeedsLogin",
        "NeedsMachineAuth",
        "Stopped",
        "NoState",
        "Starting",
    ] {
        let body = json!({
            "BackendState": state,
            "CurrentTailnet": { "MagicDNSSuffix": "tail1234.ts.net" },
            "Self": { "ID": "nSelf" },
            "Peer": {
                "k": { "ID": "n1", "HostName": "box", "DNSName": "box.tail1234.ts.net.", "OS": "linux", "Online": true }
            }
        })
        .to_string();
        let parsed = parse_status(body.as_bytes()).expect("parse signed out");
        assert_eq!(parsed.state, TailscaleState::SignedOut);
        assert!(parsed.tailnet.is_none());
        assert!(parsed.own_node_id.is_none());
        assert!(parsed.peers.is_empty());
    }

    // Without MagicDNS, falls back to TailscaleIPs[0] while keeping HostName as display name.
    let no_magic_dns = json!({
        "BackendState": "Running",
        "Self": { "ID": "nSelf", "HostName": "my-mac", "OS": "macOS" },
        "Peer": {
            "k1": {
                "ID": "nIpPeer",
                "HostName": "gpu-box",
                "DNSName": "",
                "TailscaleIPs": ["100.64.1.9"],
                "OS": "linux",
                "Online": true
            }
        }
    })
    .to_string();
    let parsed = parse_status(no_magic_dns.as_bytes()).expect("parse no magic dns");
    assert_eq!(parsed.state, TailscaleState::Connected);
    assert_eq!(parsed.tailnet, None);
    assert_eq!(
        parsed.peers,
        vec![TailnetPeer {
            id: "nIpPeer".into(),
            name: "gpu-box".into(),
            dns_name: "100.64.1.9".into(),
            os: "linux".into(),
            online: true,
        }]
    );
}

#[test]
fn discover_endpoints_handles_macos_standalone_and_linux_sockets() {
    let dir = tempfile::tempdir().expect("tempdir");

    // 1) Empty directory -> no endpoints (no errors).
    let empty = DiscoveryPaths {
        unix_sockets: vec![dir.path().join("missing.sock")],
        standalone_dir: Some(dir.path().join("no-tailscale")),
    };
    assert!(discover_endpoints(&empty).is_empty());

    // 2) macOS standalone with file ipnport + sameuserproof-<port> file.
    let standalone1 = dir.path().join("standalone1");
    std::fs::create_dir_all(&standalone1).expect("dir");
    std::fs::write(standalone1.join("ipnport"), "41112\n").expect("ipnport");
    std::fs::write(standalone1.join("sameuserproof-41112"), "secret-token-a\n").expect("proof");
    let found1 = discover_endpoints(&DiscoveryPaths {
        unix_sockets: Vec::new(),
        standalone_dir: Some(standalone1),
    });
    assert_eq!(
        found1,
        vec![Endpoint::Tcp {
            addr: "127.0.0.1:41112".parse().expect("addr"),
            password: "secret-token-a".into(),
        }]
    );

    // 3) macOS standalone with symlink ipnport + sameuserproof-<port>-<token> filename.
    #[cfg(unix)]
    {
        let standalone2 = dir.path().join("standalone2");
        std::fs::create_dir_all(&standalone2).expect("dir");
        std::os::unix::fs::symlink("41113", standalone2.join("ipnport")).expect("symlink");
        std::fs::write(standalone2.join("sameuserproof-41113-tokXYZ"), "").expect("proof");
        let found2 = discover_endpoints(&DiscoveryPaths {
            unix_sockets: Vec::new(),
            standalone_dir: Some(standalone2),
        });
        assert_eq!(
            found2,
            vec![Endpoint::Tcp {
                addr: "127.0.0.1:41113".parse().expect("addr"),
                password: "tokXYZ".into(),
            }]
        );

        // 4) Linux/open-source Unix socket deduplication when /var/run -> /run symlink points to same file.
        let run_dir = dir.path().join("run");
        std::fs::create_dir_all(&run_dir).expect("run");
        let sock = run_dir.join("tailscaled.sock");
        std::fs::write(&sock, "").expect("sock placeholder");
        let var_run = dir.path().join("var_run");
        std::os::unix::fs::symlink(&run_dir, &var_run).expect("var_run symlink");
        let found_unix = discover_endpoints(&DiscoveryPaths {
            unix_sockets: vec![var_run.join("tailscaled.sock"), sock.clone()],
            standalone_dir: None,
        });
        assert_eq!(found_unix.len(), 1);
    }
}

#[test]
fn build_view_matches_linked_hosts_without_duplicating_peers() {
    let snapshot = parse_status(&sample_status_json()).expect("parse");
    let mut linked_ids = HashSet::new();
    linked_ids.insert("host-linux".into());
    linked_ids.insert("host-other".into());

    let mut host_tailnet_ids = BTreeMap::new();
    host_tailnet_ids.insert("host-linux".into(), "nPeerLinux".into());
    // Stale entry for an unlinked host must not hide nPeerMac.
    host_tailnet_ids.insert("host-unlinked".into(), "nPeerMac".into());

    let built = build_view(&snapshot, &linked_ids, &host_tailnet_ids);
    assert_eq!(built.state, TailscaleState::Connected);
    assert_eq!(built.tailnet.as_deref(), Some("tail1234.ts.net"));
    assert_eq!(
        built.linked,
        vec![LinkedTailnetPeer {
            host_id: "host-linux".into(),
            id: "nPeerLinux".into(),
            name: "build-box".into(),
            dns_name: "build-box.tail1234.ts.net".into(),
            os: "linux".into(),
            online: true,
        }]
    );
    assert_eq!(
        built.peers,
        vec![TailnetPeer {
            id: "nPeerMac".into(),
            name: "studio".into(),
            dns_name: "studio.tail1234.ts.net".into(),
            os: "macos".into(),
            online: false,
        }]
    );
}

#[test]
fn host_tailnet_ids_persist_across_restarts_and_clear_on_unlink() {
    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).expect("data");

    let core = Core::new(BuildIdentity::default(), Some(&data)).expect("core");
    core.remote().inner.locked().stored.enabled = true;
    core.remote()
        .add_link(
            StoredLink {
                id: "host-a".into(),
                name: "build-box".into(),
                platform: "linux".into(),
                kind: None,
                linked_at: 1,
                last_seen: Some(1),
                addresses: Vec::new(),
            },
            AdmittedBy::ThisHost,
        )
        .expect("add link");
    core.tailscale()
        .apply_snapshot(&core, parse_status(&sample_status_json()).expect("parse"));
    assert!(core.tailscale().note_host_tailnet_id(
        &core,
        "host-a",
        Some("nPeerLinux".into()),
        false
    ));
    assert_eq!(
        core.tailscale().host_tailnet_id("host-a").as_deref(),
        Some("nPeerLinux")
    );
    core.flush_parts();
    assert!(data.join("host-tailnet-ids.json").is_file());

    // Reload a fresh Core from the same data dir: mapping survives even while peer is offline.
    let reloaded = Core::new(BuildIdentity::default(), Some(&data)).expect("reloaded");
    assert_eq!(
        reloaded.tailscale().host_tailnet_id("host-a").as_deref(),
        Some("nPeerLinux")
    );
    reloaded.remote().inner.locked().stored.enabled = true;
    reloaded
        .remote()
        .add_link(
            StoredLink {
                id: "host-a".into(),
                name: "build-box".into(),
                platform: "linux".into(),
                kind: None,
                linked_at: 1,
                last_seen: Some(1),
                addresses: Vec::new(),
            },
            AdmittedBy::ThisHost,
        )
        .expect("re-add link on reloaded core");
    reloaded.tailscale().apply_snapshot(
        &reloaded,
        parse_status(&sample_status_json()).expect("parse"),
    );
    let v = view(&reloaded);
    assert_eq!(v.linked.len(), 1);
    assert_eq!(v.linked[0].host_id, "host-a");
    assert_eq!(v.peers.len(), 1);
    assert_eq!(v.peers[0].id, "nPeerMac");

    // Explicit None with clear_if_none clears the mapping (e.g. peer signed out of Tailscale).
    assert!(reloaded
        .tailscale()
        .note_host_tailnet_id(&reloaded, "host-a", None, true));
    let v_after_clear = view(&reloaded);
    assert!(v_after_clear.linked.is_empty());
    assert_eq!(v_after_clear.peers.len(), 2);

    // Re-add and verify forget_host removes it on unlink.
    assert!(reloaded.tailscale().note_host_tailnet_id(
        &reloaded,
        "host-a",
        Some("nPeerLinux".into()),
        false
    ));
    reloaded.tailscale().forget_host(&reloaded, "host-a");
    assert_eq!(reloaded.tailscale().host_tailnet_id("host-a"), None);
}

#[test]
fn host_status_and_tailnet_id_params_are_backwards_compatible() {
    // Older host status JSON without `tailnetId` must deserialize cleanly.
    let old_status = json!({
        "protocolGen": 2,
        "os": "linux",
        "arch": "x86_64",
        "cores": 8,
        "memoryTotal": 16000000000u64,
        "memoryUsed": 4000000000u64,
        "diskFree": 100000000000u64,
        "activeAgents": 0,
        "buildsInUse": 0
    });
    let parsed: HostStatus = serde_json::from_value(old_status).expect("deserialize old status");
    assert_eq!(parsed.tailnet_id, None);

    // TailnetIdParams with and without tailnetId.
    let with_id: TailnetIdParams =
        serde_json::from_value(json!({ "tailnetId": "nPeer1" })).expect("with id");
    assert_eq!(with_id.tailnet_id.as_deref(), Some("nPeer1"));
    let without_id: TailnetIdParams = serde_json::from_value(json!({})).expect("without id");
    assert_eq!(without_id.tailnet_id, None);
}

async fn read_http_request_head<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
) -> (String, Vec<String>) {
    let mut request_line = String::new();
    let _ = reader.read_line(&mut request_line).await;
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).await.unwrap_or(0);
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        headers.push(line.trim().to_owned());
    }
    (request_line.trim().to_owned(), headers)
}

#[tokio::test]
async fn tcp_standalone_client_sends_sameuserproof_auth_and_reads_chunked_status() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let expected_auth = format!(
        "Authorization: Basic {}",
        base64::engine::general_purpose::STANDARD.encode(":proof-token-42")
    );
    let body = sample_status_json();
    let body_server = body.clone();
    let captured_headers: Arc<Mutex<Vec<String>>> = Arc::default();
    let captured_server = captured_headers.clone();

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept");
        let (read_half, mut write_half) = stream.into_split();
        let mut reader = BufReader::new(read_half);
        let (req_line, headers) = read_http_request_head(&mut reader).await;
        assert_eq!(req_line, "GET /localapi/v0/status HTTP/1.1");
        *captured_server.lock().unwrap() = headers;

        let mid = body_server.len() / 2;
        let first = &body_server[..mid];
        let second = &body_server[mid..];
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n",
            first.len()
        );
        write_half.write_all(resp.as_bytes()).await.unwrap();
        write_half.write_all(first).await.unwrap();
        write_half
            .write_all(format!("\r\n{:x}\r\n", second.len()).as_bytes())
            .await
            .unwrap();
        write_half.write_all(second).await.unwrap();
        write_half.write_all(b"\r\n0\r\n\r\n").await.unwrap();
        write_half.shutdown().await.unwrap();
    });

    let endpoint = Endpoint::Tcp {
        addr,
        password: "proof-token-42".into(),
    };
    let fetched = fetch_status(&endpoint).await.expect("fetch status");
    server.await.expect("server join");

    assert_eq!(fetched, body);
    let headers = captured_headers.lock().unwrap();
    assert!(headers.iter().any(|h| h == "Host: local-tailscaled.sock"));
    assert!(headers.iter().any(|h| h == "Sec-Tailscale: localapi"));
    assert!(headers.iter().any(|h| h == &expected_auth));
}

#[cfg(unix)]
#[tokio::test]
async fn unix_localapi_watch_loop_tracks_updates_and_recovers_to_not_found() {
    let dir = tempfile::tempdir().expect("tempdir");
    let sock_path = dir.path().join("tailscaled.sock");
    let listener = UnixListener::bind(&sock_path).expect("bind unix");

    let status_body: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(sample_status_json()));
    let status_server = status_body.clone();
    let (bus_tx, bus_rx) = mpsc::unbounded_channel::<Option<Vec<u8>>>();
    let bus_rx = Arc::new(tokio::sync::Mutex::new(Some(bus_rx)));

    let server = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let status_server = status_server.clone();
            let bus_rx = bus_rx.clone();
            tokio::spawn(async move {
                let (read_half, mut write_half) = stream.into_split();
                let mut reader = BufReader::new(read_half);
                let (req_line, headers) = read_http_request_head(&mut reader).await;
                assert!(headers.iter().any(|h| h == "Host: local-tailscaled.sock"));
                assert!(headers.iter().any(|h| h == "Sec-Tailscale: localapi"));

                if req_line.starts_with("GET /localapi/v0/status ") {
                    let body = status_server.lock().unwrap().clone();
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                        body.len()
                    );
                    let _ = write_half.write_all(head.as_bytes()).await;
                    let _ = write_half.write_all(&body).await;
                    let _ = write_half.shutdown().await;
                } else if req_line.starts_with("GET /localapi/v0/watch-ipn-bus") {
                    let head =
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n";
                    let _ = write_half.write_all(head.as_bytes()).await;
                    let mut rx_opt = bus_rx.lock().await.take();
                    if let Some(ref mut rx) = rx_opt {
                        while let Some(chunk_opt) = rx.recv().await {
                            let Some(chunk) = chunk_opt else {
                                let _ = write_half.write_all(b"0\r\n\r\n").await;
                                break;
                            };
                            let frame = format!("{:x}\r\n", chunk.len());
                            if write_half.write_all(frame.as_bytes()).await.is_err()
                                || write_half.write_all(&chunk).await.is_err()
                                || write_half.write_all(b"\r\n").await.is_err()
                                || write_half.flush().await.is_err()
                            {
                                break;
                            }
                        }
                    }
                    let _ = write_half.shutdown().await;
                }
            });
        }
    });

    let core = Core::new(BuildIdentity::default(), None).expect("core");
    let paths = DiscoveryPaths {
        unix_sockets: vec![sock_path.clone()],
        standalone_dir: None,
    };
    let timings = WatchTimings {
        retry_steps: [
            Duration::from_millis(20),
            Duration::from_millis(20),
            Duration::from_millis(20),
        ],
        coalesce: Duration::from_millis(10),
        fallback_refresh: Duration::from_secs(30),
    };
    let watcher = tokio::spawn(watch_loop_with(core.clone(), paths, timings));

    // Wait for initial Connected state.
    tokio::time::timeout(Duration::from_secs(2), async {
        while view(&core).state != TailscaleState::Connected {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("connected state");
    assert_eq!(view(&core).peers.len(), 2);

    // Update status to SignedOut and push a watch-ipn-bus notification.
    *status_body.lock().unwrap() = json!({
        "BackendState": "NeedsLogin"
    })
    .to_string()
    .into_bytes();
    bus_tx
        .send(Some(b"{\"State\":2}\n".to_vec()))
        .expect("send bus event");

    tokio::time::timeout(Duration::from_secs(2), async {
        while view(&core).state != TailscaleState::SignedOut {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("signed out state");
    assert!(view(&core).peers.is_empty());

    // Simulate daemon exiting: close bus, abort server, remove socket -> transitions to NotFound.
    let _ = bus_tx.send(None);
    server.abort();
    let _ = std::fs::remove_file(&sock_path);

    tokio::time::timeout(Duration::from_secs(2), async {
        while view(&core).state != TailscaleState::NotFound {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("not found state");

    watcher.abort();
}

#[cfg(unix)]
#[tokio::test]
async fn ipn_bus_stream_preserves_multiple_events_in_one_chunk() {
    let dir = tempfile::tempdir().expect("tempdir");
    let sock_path = dir.path().join("bus.sock");
    let listener = UnixListener::bind(&sock_path).expect("bind");

    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let (read_half, mut write_half) = stream.split();
        let mut reader = BufReader::new(read_half);
        let _ = read_http_request_head(&mut reader).await;

        let payload = b"{\"a\":1}\n{\"b\":2}\n";
        let resp = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n",
            payload.len()
        );
        write_half.write_all(resp.as_bytes()).await.unwrap();
        write_half.write_all(payload).await.unwrap();
        write_half.write_all(b"\r\n0\r\n\r\n").await.unwrap();
        write_half.shutdown().await.unwrap();
    });

    let mut bus = open_watch_bus(&Endpoint::Unix(sock_path))
        .await
        .expect("open bus");
    assert!(bus.next_event().await.expect("first"));
    assert!(bus.next_event().await.expect("second"));
    assert!(!bus.next_event().await.expect("eof"));
    server.await.expect("server");
}

#[test]
fn parse_whois_user_id_validates_user_and_rejects_mismatches() {
    use super::status::parse_whois_user_id;

    let matching = json!({
        "Node": { "User": 12345 },
        "UserProfile": { "ID": 12345, "LoginName": "secret@example.com", "DisplayName": "Secret" }
    })
    .to_string();
    assert_eq!(
        parse_whois_user_id(matching.as_bytes()).expect("matching"),
        Some(12345)
    );

    let node_only = json!({ "Node": { "User": 777 } }).to_string();
    assert_eq!(
        parse_whois_user_id(node_only.as_bytes()).expect("node only"),
        Some(777)
    );

    let mismatched = json!({
        "Node": { "User": 12345 },
        "UserProfile": { "ID": 99999 }
    })
    .to_string();
    assert_eq!(
        parse_whois_user_id(mismatched.as_bytes()).expect("mismatched"),
        None
    );

    let zero_user = json!({ "Node": { "User": 0 } }).to_string();
    assert_eq!(
        parse_whois_user_id(zero_user.as_bytes()).expect("zero user"),
        None
    );

    assert!(parse_whois_user_id(b"not json").is_err());
}

#[tokio::test]
async fn verify_same_user_with_admits_same_user_and_rejects_others_without_pii() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");

    let server = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (read_half, mut write_half) = stream.into_split();
                let mut reader = BufReader::new(read_half);
                let (req_line, headers) = read_http_request_head(&mut reader).await;
                assert!(headers.iter().any(|h| h == "Sec-Tailscale: localapi"));

                let (status, body) = if req_line.contains("addr=100.64.0.2%3A41234") {
                    (
                        "200 OK",
                        json!({
                            "Node": { "User": 12345 },
                            "UserProfile": { "ID": 12345, "LoginName": "person@example.com" }
                        })
                        .to_string(),
                    )
                } else if req_line.contains("addr=%5Bfd7a%3A115c%3Aa1e0%3A%3A2%5D%3A41234") {
                    (
                        "200 OK",
                        json!({
                            "Node": { "User": 99999 },
                            "UserProfile": { "ID": 99999, "LoginName": "coworker@example.com" }
                        })
                        .to_string(),
                    )
                } else {
                    ("404 Not Found", "not found".to_owned())
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = write_half.write_all(resp.as_bytes()).await;
                let _ = write_half.shutdown().await;
            });
        }
    });

    let endpoint = Endpoint::Tcp {
        addr,
        password: "proof-token".into(),
    };
    let core = Core::new(BuildIdentity::default(), None).expect("core");
    let ts = core.tailscale();

    // Disconnected state fails closed even for a valid tailnet IP.
    assert!(ts
        .verify_same_user_with(&endpoint, "100.64.0.2:41234".parse().unwrap())
        .await
        .is_err());

    ts.apply_snapshot(&core, parse_status(&sample_status_json()).expect("parse"));

    // Same user ID -> admitted.
    ts.verify_same_user_with(&endpoint, "100.64.0.2:41234".parse().unwrap())
        .await
        .expect("same user admitted");

    // Different user ID on IPv6 tailnet -> rejected without leaking LoginName.
    let err = ts
        .verify_same_user_with(&endpoint, "[fd7a:115c:a1e0::2]:41234".parse().unwrap())
        .await
        .unwrap_err();
    assert!(!err.contains("coworker@example.com"));
    assert!(!err.contains("person@example.com"));

    // Unknown tailnet IP -> 404 -> fails closed.
    assert!(ts
        .verify_same_user_with(&endpoint, "100.64.0.99:41234".parse().unwrap())
        .await
        .is_err());

    // Non-tailnet IPs -> rejected immediately.
    assert!(ts
        .verify_same_user_with(&endpoint, "127.0.0.1:41234".parse().unwrap())
        .await
        .is_err());
    assert!(ts
        .verify_same_user_with(&endpoint, "192.168.1.9:41234".parse().unwrap())
        .await
        .is_err());

    server.abort();
}
