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
    core.servers()
        .primary()
        .remote
        .inner
        .locked()
        .stored
        .enabled = true;
    core.servers()
        .primary()
        .remote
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
    reloaded
        .servers()
        .primary()
        .remote
        .inner
        .locked()
        .stored
        .enabled = true;
    reloaded
        .servers()
        .primary()
        .remote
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

#[test]
fn serve_config_merge_and_remove_preserves_external_entries_and_unknown_fields() {
    use std::collections::BTreeSet;

    use sikemux_view::tailscale::ShareBlockerKind;

    use super::serve_config::{
        allocate_funnel_port, apply_funnel_entry, apply_serve_entry, parse_serve_config,
        remove_all_owned, OwnedBinding,
    };

    let initial_json = json!({
        "TCP": {
            "443": { "HTTPS": true },
            "8080": { "HTTPS": true },
            "9000": { "TCPForward": "127.0.0.1:9000", "CustomTcpField": 42 }
        },
        "Web": {
            "my-mac.tail1234.ts.net:443": {
                "Handlers": {
                    "/": { "Proxy": "http://127.0.0.1:7777" }
                }
            },
            "my-mac.tail1234.ts.net:8080": {
                "Handlers": {
                    "/": { "Proxy": "http://127.0.0.1:8080", "CustomHandler": "keep" }
                },
                "CustomWebField": true
            }
        },
        "AllowFunnel": {
            "my-mac.tail1234.ts.net:443": true
        },
        "Foreground": {
            "session-external": { "TCP": { "9999": { "HTTP": true } } }
        }
    });
    let original = parse_serve_config(&serde_json::to_vec(&initial_json).unwrap()).unwrap();
    let mut cfg = original.clone();

    // Must never overwrite an external entry on port 8080.
    let conflict = apply_serve_entry(&mut cfg, "my-mac.tail1234.ts.net", 8080, 8080, false)
        .expect_err("port conflict");
    assert_eq!(conflict.kind, ShareBlockerKind::PortConflict);
    assert_eq!(cfg, original);

    // Add Sikemux private Serve on :3000.
    apply_serve_entry(&mut cfg, "my-mac.tail1234.ts.net", 3000, 3000, false).expect("serve 3000");
    assert_eq!(
        cfg.web
            .get("my-mac.tail1234.ts.net:3000")
            .and_then(|w| w.handlers.get("/"))
            .and_then(|h| h.proxy.as_deref()),
        Some("http://127.0.0.1:3000")
    );

    // Allocate Funnel port: 443 is externally occupied so Sikemux must pick 8443.
    let funnel_port = allocate_funnel_port(&cfg, &BTreeSet::new(), Some(3000)).expect("funnel");
    assert_eq!(funnel_port, 8443);
    apply_funnel_entry(&mut cfg, "my-mac.tail1234.ts.net", funnel_port, 3000, false)
        .expect("apply funnel");
    assert_eq!(
        cfg.allow_funnel.get("my-mac.tail1234.ts.net:8443"),
        Some(&true)
    );
    // External 443 entry remains untouched.
    assert_eq!(
        cfg.allow_funnel.get("my-mac.tail1234.ts.net:443"),
        Some(&true)
    );

    // Removing ONLY Sikemux-owned bindings restores external entries + unknown fields verbatim.
    let owned = vec![
        OwnedBinding {
            dns_name: "my-mac.tail1234.ts.net".into(),
            port: 3000,
        },
        OwnedBinding {
            dns_name: "my-mac.tail1234.ts.net".into(),
            port: 8443,
        },
    ];
    assert!(remove_all_owned(&mut cfg, &owned));
    assert_eq!(cfg, original);
}

#[test]
fn funnel_port_allocation_strictly_uses_443_8443_10000_and_reports_exhaustion() {
    use std::collections::BTreeSet;

    use sikemux_view::tailscale::ShareBlockerKind;

    use super::serve_config::{
        allocate_funnel_port, apply_funnel_entry, ServeConfig, FUNNEL_PORTS,
    };

    assert_eq!(FUNNEL_PORTS, [443, 8443, 10000]);

    let mut cfg = ServeConfig::default();
    // Never attempt :3000 for Funnel.
    let bad = apply_funnel_entry(&mut cfg, "studio.tail1234.ts.net", 3000, 3000, false)
        .expect_err("must reject 3000");
    assert_eq!(bad.kind, ShareBlockerKind::FunnelPortsExhausted);

    let mut reserved = BTreeSet::new();
    let p1 = allocate_funnel_port(&cfg, &reserved, Some(3000)).expect("first");
    assert_eq!(p1, 443);
    apply_funnel_entry(&mut cfg, "studio.tail1234.ts.net", p1, 3000, false).unwrap();
    reserved.insert(p1);

    let p2 = allocate_funnel_port(&cfg, &reserved, Some(5173)).expect("second");
    assert_eq!(p2, 8443);
    apply_funnel_entry(&mut cfg, "studio.tail1234.ts.net", p2, 5173, false).unwrap();
    reserved.insert(p2);

    let p3 = allocate_funnel_port(&cfg, &reserved, Some(8080)).expect("third");
    assert_eq!(p3, 10000);
    apply_funnel_entry(&mut cfg, "studio.tail1234.ts.net", p3, 8080, false).unwrap();
    reserved.insert(p3);

    // 4th concurrent Funnel must fail cleanly with FunnelPortsExhausted.
    let exhausted = allocate_funnel_port(&cfg, &reserved, Some(9000)).expect_err("exhausted");
    assert_eq!(exhausted.kind, ShareBlockerKind::FunnelPortsExhausted);
}

#[test]
fn status_parses_https_and_funnel_capabilities() {
    let capable = json!({
        "BackendState": "Running",
        "CertDomains": ["studio.tail1234.ts.net"],
        "CurrentTailnet": { "MagicDNSSuffix": "tail1234.ts.net" },
        "Self": {
            "ID": "nSelf001",
            "HostName": "studio",
            "DNSName": "studio.tail1234.ts.net.",
            "OS": "macOS",
            "Capabilities": ["https://tailscale.com/cap/funnel"]
        }
    });
    let snap = parse_status(&serde_json::to_vec(&capable).unwrap()).unwrap();
    assert!(snap.https_enabled);
    assert!(snap.funnel_capable);
    assert_eq!(
        snap.self_dns_name.as_deref(),
        Some("studio.tail1234.ts.net")
    );
    assert_eq!(snap.self_host_name.as_deref(), Some("studio"));
    assert_eq!(snap.self_os.as_deref(), Some("macos"));

    // CapMap variant + missing CertDomains -> https_enabled = false, funnel_capable = true.
    let no_https = json!({
        "BackendState": "Running",
        "CertDomains": [],
        "CurrentTailnet": { "MagicDNSSuffix": "tail1234.ts.net" },
        "Self": {
            "ID": "nSelf001",
            "HostName": "linux-box",
            "DNSName": "linux-box.tail1234.ts.net.",
            "OS": "linux",
            "CapMap": { "https://tailscale.com/cap/funnel": [] }
        }
    });
    let snap2 = parse_status(&serde_json::to_vec(&no_https).unwrap()).unwrap();
    assert!(!snap2.https_enabled);
    assert!(snap2.funnel_capable);
    assert_eq!(snap2.self_os.as_deref(), Some("linux"));
}

#[tokio::test]
async fn vite_403_probe_detects_allowed_hosts_and_ignores_ok_or_other_403() {
    use super::probe::probe_host_blocked;

    // 1. Vite 403 allowedHosts response -> returns structured HostBlockedHint.
    let vite_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let vite_port = vite_listener.local_addr().unwrap().port();
    let seen_host = Arc::new(Mutex::new(String::new()));
    let seen_host_srv = seen_host.clone();
    let vite_srv = tokio::spawn(async move {
        let (mut stream, _) = vite_listener.accept().await.unwrap();
        let (read_half, mut write_half) = stream.split();
        let mut reader = BufReader::new(read_half);
        let (_req_line, headers) = read_http_request_head(&mut reader).await;
        for line in headers {
            if let Some((k, v)) = line.split_once(':') {
                if k.eq_ignore_ascii_case("host") {
                    *seen_host_srv.lock().unwrap() = v.trim().to_owned();
                }
            }
        }
        let body = "Blocked request. This host (\"studio.tail1234.ts.net\") is not allowed.\nTo allow this host, add \"studio.tail1234.ts.net\" to `server.allowedHosts` in vite.config.js.";
        let resp = format!(
            "HTTP/1.1 403 Forbidden\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        write_half.write_all(resp.as_bytes()).await.unwrap();
        write_half.shutdown().await.unwrap();
    });

    let hint = probe_host_blocked(vite_port, "studio.tail1234.ts.net")
        .await
        .expect("vite hint expected");
    vite_srv.await.unwrap();
    assert_eq!(*seen_host.lock().unwrap(), "studio.tail1234.ts.net");
    assert_eq!(hint.status_code, 403);
    assert_eq!(hint.framework, "vite");
    assert_eq!(hint.host, "studio.tail1234.ts.net");
    assert!(hint.fix_snippet.contains("allowedHosts"));

    // 2. 200 OK -> None.
    let ok_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ok_port = ok_listener.local_addr().unwrap().port();
    let ok_srv = tokio::spawn(async move {
        let (mut stream, _) = ok_listener.accept().await.unwrap();
        let (read_half, mut write_half) = stream.split();
        let mut reader = BufReader::new(read_half);
        let _ = read_http_request_head(&mut reader).await;
        write_half
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .await
            .unwrap();
        write_half.shutdown().await.unwrap();
    });
    assert!(probe_host_blocked(ok_port, "studio.tail1234.ts.net")
        .await
        .is_none());
    ok_srv.await.unwrap();

    // 3. Non-Vite 403 -> None.
    let auth_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let auth_port = auth_listener.local_addr().unwrap().port();
    let auth_srv = tokio::spawn(async move {
        let (mut stream, _) = auth_listener.accept().await.unwrap();
        let (read_half, mut write_half) = stream.split();
        let mut reader = BufReader::new(read_half);
        let _ = read_http_request_head(&mut reader).await;
        write_half
            .write_all(
                b"HTTP/1.1 403 Forbidden\r\nContent-Length: 17\r\nConnection: close\r\n\r\nLogin required.\r\n",
            )
            .await
            .unwrap();
        write_half.shutdown().await.unwrap();
    });
    assert!(probe_host_blocked(auth_port, "studio.tail1234.ts.net")
        .await
        .is_none());
    auth_srv.await.unwrap();
}

async fn read_http_request_with_body<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
) -> (String, Vec<u8>) {
    use tokio::io::AsyncReadExt;

    let (request_line, headers) = read_http_request_head(reader).await;
    let mut content_length = 0usize;
    for line in headers {
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        let _ = reader.read_exact(&mut body).await;
    }
    (request_line, body)
}

fn spawn_mock_serve_localapi(
    initial_config: serde_json::Value,
    post_error: Option<(u16, String)>,
) -> (
    Endpoint,
    Arc<Mutex<serde_json::Value>>,
    tokio::task::JoinHandle<()>,
) {
    let std_listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    std_listener.set_nonblocking(true).unwrap();
    let addr = std_listener.local_addr().unwrap();
    let listener = TcpListener::from_std(std_listener).unwrap();
    let store = Arc::new(Mutex::new(initial_config));
    let store_srv = store.clone();
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let store_conn = store_srv.clone();
            let post_err = post_error.clone();
            tokio::spawn(async move {
                let (read_half, mut write_half) = stream.split();
                let mut reader = BufReader::new(read_half);
                let (head, body) = read_http_request_with_body(&mut reader).await;
                let first_line = head.lines().next().unwrap_or("");
                if first_line.starts_with("GET /localapi/v0/serve-config ") {
                    let payload = serde_json::to_vec(&*store_conn.lock().unwrap()).unwrap();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    let _ = write_half.write_all(resp.as_bytes()).await;
                    let _ = write_half.write_all(&payload).await;
                } else if first_line.starts_with("POST /localapi/v0/serve-config ") {
                    if let Some((status, msg)) = post_err {
                        let resp = format!(
                            "HTTP/1.1 {status} Error\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{msg}",
                            msg.len()
                        );
                        let _ = write_half.write_all(resp.as_bytes()).await;
                    } else if let Ok(parsed) = serde_json::from_slice::<serde_json::Value>(&body) {
                        *store_conn.lock().unwrap() = parsed;
                        let _ = write_half
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                    } else {
                        let _ = write_half
                            .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                    }
                } else {
                    let _ = write_half
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                }
                let _ = write_half.shutdown().await;
            });
        }
    });
    (
        Endpoint::Tcp {
            addr,
            password: "secret".into(),
        },
        store,
        handle,
    )
}

fn make_running_run(
    execution_id: &str,
    label: &str,
    preview_port: u16,
) -> crate::harness::runs::Run {
    use sikemux_view::runs::{Launch, Run, RunStatus};
    Run {
        execution_id: execution_id.into(),
        task_id: "web".into(),
        project: "/tmp/proj".into(),
        agent_id: None,
        pty_id: None,
        status: RunStatus::Running,
        launch: Launch::Done,
        exit_code: None,
        signal: None,
        label: Some(label.into()),
        command: Some("pnpm dev".into()),
        cwd: Some("/tmp/proj".into()),
        preview_url: Some(format!("http://localhost:{preview_port}")),
        started_at: Some(1_700_000_000_000),
        ready_when: None,
        launch_spec: None,
        error: None,
        uncontained: false,
    }
}

#[tokio::test]
async fn end_to_end_share_lifecycle_restart_stop_and_shutdown_cleanup() {
    use sikemux_calls::tailscale::{
        TailscaleFunnelStartParams, TailscaleShareStartParams, TailscaleSharesParams,
    };
    use sikemux_view::tailscale::ShareBlockerKind;

    let external_seed = json!({
        "TCP": { "9000": { "TCPForward": "127.0.0.1:9000" } },
        "ExtraTop": "preserve-me"
    });
    let (endpoint, store, srv) = spawn_mock_serve_localapi(external_seed.clone(), None);

    let core = Core::new(BuildIdentity::default(), None).expect("core");
    let snap = parse_status(
        &serde_json::to_vec(&json!({
            "BackendState": "Running",
            "CertDomains": ["studio.tail1234.ts.net"],
            "CurrentTailnet": { "MagicDNSSuffix": "tail1234.ts.net" },
            "Self": {
                "ID": "nSelf001",
                "HostName": "studio",
                "DNSName": "studio.tail1234.ts.net.",
                "OS": "macOS",
                "Capabilities": ["https://tailscale.com/cap/funnel"]
            }
        }))
        .unwrap(),
    )
    .unwrap();
    core.tailscale().set_endpoint(Some(endpoint));
    core.tailscale().apply_snapshot(&core, snap);

    let run1 = make_running_run("exec-1", "Web", 3000);
    core.harness().insert_test_run(run1.clone());

    // First-use must return cert_log_notice blocker when not yet acknowledged.
    let first = super::start_private(
        &core,
        TailscaleShareStartParams {
            execution_id: "exec-1".into(),
            port: None,
            acknowledge_cert_log: false,
        },
    )
    .await
    .unwrap();
    assert!(first.share.is_none());
    assert_eq!(
        first.blocker.as_ref().map(|b| b.kind),
        Some(ShareBlockerKind::CertLogNotice)
    );
    assert!(first.capabilities.cert_log_notice);

    // Acknowledge and start private Serve on :3000.
    let started = super::start_private(
        &core,
        TailscaleShareStartParams {
            execution_id: "exec-1".into(),
            port: None,
            acknowledge_cert_log: true,
        },
    )
    .await
    .unwrap();
    let share = started.share.expect("private share");
    assert_eq!(
        share.private_url.as_deref(),
        Some("https://studio.tail1234.ts.net:3000")
    );
    assert!(share.public_url.is_none());

    // Start public Funnel (allocates :443).
    let funneled = super::start_funnel(
        &core,
        TailscaleFunnelStartParams {
            execution_id: "exec-1".into(),
            port: None,
            acknowledge_cert_log: true,
        },
    )
    .await
    .unwrap();
    let fshare = funneled.share.expect("funnel share");
    assert_eq!(
        fshare.public_url.as_deref(),
        Some("https://studio.tail1234.ts.net")
    );
    assert_eq!(fshare.public_port, Some(443));
    assert!(fshare.public_started_at.is_some());

    // Verify read-only share metadata appears in both RunView and agent harness output.
    let run_views = crate::server::tasks::runs(&core);
    let rv = run_views
        .iter()
        .find(|r| r.run.execution_id == "exec-1")
        .expect("run view");
    assert_eq!(
        rv.share.as_ref().and_then(|s| s.private_url.as_deref()),
        Some("https://studio.tail1234.ts.net:3000")
    );
    assert_eq!(
        rv.share.as_ref().and_then(|s| s.public_url.as_deref()),
        Some("https://studio.tail1234.ts.net")
    );
    let agent_json = crate::server::harness::for_agent(&core, &run1);
    assert_eq!(
        agent_json["share"]["privateUrl"].as_str(),
        Some("https://studio.tail1234.ts.net:3000")
    );
    assert_eq!(
        agent_json["share"]["publicUrl"].as_str(),
        Some("https://studio.tail1234.ts.net")
    );

    // Restart process: MUST close public Funnel immediately and NEVER reopen it,
    // while automatically re-attaching private Serve to exec-2.
    let run2 = make_running_run("exec-2", "Web", 3000);
    core.harness().insert_test_run(run2);
    core.tailscale()
        .prepare_restart(&core, "exec-1", "exec-2")
        .await;
    // Public Funnel must already be gone from serve-config!
    {
        let cfg = store.lock().unwrap().clone();
        assert!(cfg.get("AllowFunnel").is_none());
        assert!(cfg["TCP"].get("443").is_none());
    }
    // Stopping exec-1 during restart must NOT emit a "sharing stopped" notice.
    core.tailscale()
        .on_process_ended(&core, "exec-1", Some("Web"))
        .await;
    assert!(super::shares_view(&core, TailscaleSharesParams::default())
        .stopped_shares
        .is_empty());

    core.tailscale()
        .finish_restart(&core, "exec-2", Some("http://localhost:3000"))
        .await;
    let after_restart = super::shares_view(&core, TailscaleSharesParams::default());
    assert_eq!(after_restart.shares.len(), 1);
    assert_eq!(after_restart.shares[0].execution_id, "exec-2");
    assert_eq!(
        after_restart.shares[0].private_url.as_deref(),
        Some("https://studio.tail1234.ts.net:3000")
    );
    assert!(
        after_restart.shares[0].public_url.is_none(),
        "public Funnel must NEVER auto-reopen on restart"
    );

    // Stop exec-2: must remove :3000 from serve-config, preserve external :9000 + ExtraTop,
    // and emit the "sharing stopped" toast notice.
    core.tailscale()
        .on_process_ended(&core, "exec-2", Some("Web"))
        .await;
    let after_stop = super::shares_view(&core, TailscaleSharesParams::default());
    assert!(after_stop.shares.is_empty());
    assert_eq!(after_stop.stopped_shares.len(), 1);
    assert_eq!(
        after_stop.stopped_shares[0].message,
        "Web stopped. Its links are closed."
    );
    {
        let cfg = store.lock().unwrap().clone();
        assert_eq!(cfg["ExtraTop"], json!("preserve-me"));
        assert_eq!(cfg["TCP"]["9000"]["TCPForward"], json!("127.0.0.1:9000"));
        assert!(cfg["TCP"].get("3000").is_none());
    }

    // Core shutdown cleanup: start share + Funnel on exec-3, then shut down cleanly.
    let run3 = make_running_run("exec-3", "API", 4000);
    core.harness().insert_test_run(run3);
    super::start_private(
        &core,
        TailscaleShareStartParams {
            execution_id: "exec-3".into(),
            port: None,
            acknowledge_cert_log: true,
        },
    )
    .await
    .unwrap();
    super::start_funnel(
        &core,
        TailscaleFunnelStartParams {
            execution_id: "exec-3".into(),
            port: None,
            acknowledge_cert_log: true,
        },
    )
    .await
    .unwrap();

    core.tailscale().shutdown_cleanup().await;
    {
        let cfg = store.lock().unwrap().clone();
        assert_eq!(cfg["ExtraTop"], json!("preserve-me"));
        assert_eq!(cfg["TCP"]["9000"]["TCPForward"], json!("127.0.0.1:9000"));
        assert!(cfg["TCP"].get("4000").is_none());
        assert!(cfg["TCP"].get("443").is_none());
        assert!(cfg.get("AllowFunnel").is_none());
    }
    srv.abort();
}

#[tokio::test]
async fn blocker_states_https_disabled_funnel_not_approved_and_linux_operator() {
    use sikemux_calls::tailscale::{TailscaleFunnelStartParams, TailscaleShareStartParams};
    use sikemux_view::tailscale::{ShareBlockerKind, LINUX_OPERATOR_COMMAND};

    let core = Core::new(BuildIdentity::default(), None).expect("core");
    core.harness()
        .insert_test_run(make_running_run("exec-b", "Web", 3000));

    let (endpoint_ok, _store, srv_ok) = spawn_mock_serve_localapi(json!({}), None);
    core.tailscale().set_endpoint(Some(endpoint_ok));

    // 1. HTTPS disabled blocker.
    let snap_no_https = parse_status(
        &serde_json::to_vec(&json!({
            "BackendState": "Running",
            "CertDomains": [],
            "CurrentTailnet": { "MagicDNSSuffix": "tail1234.ts.net" },
            "Self": {
                "ID": "nSelf001",
                "HostName": "studio",
                "DNSName": "studio.tail1234.ts.net.",
                "OS": "macOS"
            }
        }))
        .unwrap(),
    )
    .unwrap();
    core.tailscale().apply_snapshot(&core, snap_no_https);
    let out = super::start_private(
        &core,
        TailscaleShareStartParams {
            execution_id: "exec-b".into(),
            port: Some(3000),
            acknowledge_cert_log: true,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        out.blocker.as_ref().map(|b| b.kind),
        Some(ShareBlockerKind::HttpsDisabled)
    );
    assert!(out.capabilities.https_disabled);
    assert_eq!(
        out.blocker.as_ref().and_then(|b| b.action_url.as_deref()),
        Some("https://login.tailscale.com/admin/dns")
    );

    // 2. Funnel not approved blocker.
    let snap_no_funnel = parse_status(
        &serde_json::to_vec(&json!({
            "BackendState": "Running",
            "CertDomains": ["studio.tail1234.ts.net"],
            "CurrentTailnet": { "MagicDNSSuffix": "tail1234.ts.net" },
            "Self": {
                "ID": "nSelf001",
                "HostName": "studio",
                "DNSName": "studio.tail1234.ts.net.",
                "OS": "macOS",
                "Capabilities": []
            }
        }))
        .unwrap(),
    )
    .unwrap();
    core.tailscale().apply_snapshot(&core, snap_no_funnel);
    let out2 = super::start_funnel(
        &core,
        TailscaleFunnelStartParams {
            execution_id: "exec-b".into(),
            port: Some(3000),
            acknowledge_cert_log: true,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        out2.blocker.as_ref().map(|b| b.kind),
        Some(ShareBlockerKind::FunnelNotApproved)
    );
    assert!(out2.capabilities.funnel_not_approved);
    assert_eq!(
        out2.blocker.as_ref().and_then(|b| b.action_url.as_deref()),
        Some("https://login.tailscale.com/admin/acls")
    );

    // 3. Linux operator needed blocker when LocalAPI denies serve-config write.
    let (endpoint_denied, _store2, srv_denied) = spawn_mock_serve_localapi(
        json!({}),
        Some((403, "Access denied: serve config denied".into())),
    );
    core.tailscale().set_endpoint(Some(endpoint_denied));
    let snap_linux = parse_status(
        &serde_json::to_vec(&json!({
            "BackendState": "Running",
            "CertDomains": ["build-box.tail1234.ts.net"],
            "CurrentTailnet": { "MagicDNSSuffix": "tail1234.ts.net" },
            "Self": {
                "ID": "nSelf001",
                "HostName": "build-box",
                "DNSName": "build-box.tail1234.ts.net.",
                "OS": "linux",
                "Capabilities": ["https://tailscale.com/cap/funnel"]
            }
        }))
        .unwrap(),
    )
    .unwrap();
    core.tailscale().apply_snapshot(&core, snap_linux);
    let out3 = super::start_private(
        &core,
        TailscaleShareStartParams {
            execution_id: "exec-b".into(),
            port: Some(3000),
            acknowledge_cert_log: true,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        out3.blocker.as_ref().map(|b| b.kind),
        Some(ShareBlockerKind::LinuxOperatorNeeded)
    );
    assert_eq!(
        out3.blocker.as_ref().and_then(|b| b.command.as_deref()),
        Some(LINUX_OPERATOR_COMMAND)
    );
    assert!(out3.capabilities.linux_operator_needed);
    assert_eq!(
        out3.capabilities.linux_operator_command.as_deref(),
        Some(LINUX_OPERATOR_COMMAND)
    );

    srv_ok.abort();
    srv_denied.abort();
}
