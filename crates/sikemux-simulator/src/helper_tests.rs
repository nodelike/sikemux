use super::*;

#[test]
fn a_result_goes_to_the_request_it_answers() {
    let (id, reply) = parse_reply(r#"{"id":7,"type":"result","pid":42}"#).unwrap();
    assert_eq!(id, 7);
    assert_eq!(reply.unwrap(), serde_json::json!({ "pid": 42 }));
}

#[test]
fn an_error_carries_the_helpers_message() {
    let (id, reply) = parse_reply(
        r#"{"id":3,"type":"error","reason":"notBooted","message":"iPhone 17 is not running."}"#,
    )
    .unwrap();
    assert_eq!(id, 3);
    assert_eq!(
        reply.unwrap_err(),
        "iPhone 17 is not running. Call sim attach to start it, or ask the person."
    );
}

fn script(body: &str) -> (tempfile::TempDir, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sikemux-sim");
    std::fs::write(&path, body).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    (dir, path)
}

fn request(kind: &str) -> Map<String, Value> {
    json!({ "type": kind }).as_object().cloned().unwrap()
}

#[tokio::test]
async fn a_helper_that_stops_fails_only_its_own_requests() {
    let (_dir, path) = script(
        "#!/bin/sh\nwhile IFS= read -r line; do\n  id=$(printf '%s' \"$line\" | sed -E 's/.*\"id\":([0-9]+).*/\\1/')\n  case \"$line\" in\n    *quit*) exit 0 ;;\n    *) echo \"{\\\"id\\\":$id,\\\"type\\\":\\\"result\\\"}\" ;;\n  esac\ndone\n",
    );
    let sim = SimManager::default();
    assert!(sim.call(path.clone(), request("quit")).await.is_err());
    let first = sim.generation.load(Ordering::SeqCst);
    sim.call(path.clone(), request("devices"))
        .await
        .expect("a new helper answers");
    assert_eq!(sim.generation.load(Ordering::SeqCst), first + 1);
    sim.drain();
}

#[tokio::test]
async fn a_helper_that_stops_answering_is_restarted() {
    let (_dir, path) = script("#!/bin/sh\nwhile IFS= read -r line; do :; done\n");
    let sim = SimManager::default();
    for _ in 0..HANGS_BEFORE_RESTART {
        let _ = sim.call_within(path.clone(), request("tree"), HANG).await;
    }
    let first = sim.generation.load(Ordering::SeqCst);
    let _ = sim
        .call_within(path.clone(), request("tree"), Duration::from_millis(10))
        .await;
    assert_eq!(
        sim.generation.load(Ordering::SeqCst),
        first + 1,
        "a fresh helper was started"
    );
    sim.drain();
}

/// Drives a real simulator: `SIKEMUX_SIM_EXECUTABLE=… cargo test sim -- --ignored`.
#[tokio::test]
#[ignore = "needs Xcode, a simulator and a built sikemux-sim"]
async fn the_helper_lists_boots_and_reads_a_device() {
    let sim = SimManager::default();
    let helper = local_helper().expect("set SIKEMUX_SIM_EXECUTABLE to a built sikemux-sim");
    let call = |value: Value| sim.call(helper.clone(), value.as_object().cloned().unwrap());
    let devices = call(json!({ "type": "devices" })).await.unwrap();
    let device = devices["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|device| device["state"] == "booted")
        .or_else(|| devices["devices"].get(0))
        .unwrap()
        .clone();
    let udid = device["udid"].as_str().unwrap().to_owned();
    let was_booted = device["state"] == "booted";
    call(json!({ "type": "boot", "udid": udid })).await.unwrap();
    // A device says it is booted a little before its screen can be read, as sim attach allows for.
    let mut tree = Err(String::new());
    for _ in 0..crate::tools::SCREEN_READY_READS {
        tree = call(json!({ "type": "tree", "udid": udid })).await;
        if tree.is_ok() {
            break;
        }
        tokio::time::sleep(crate::tools::SCREEN_READY_STEP).await;
    }
    assert!(tree.unwrap()["elements"].is_array());
    let missing =
        call(json!({ "type": "tapLabel", "udid": udid, "label": "no such label anywhere" }))
            .await
            .unwrap_err();
    assert!(
        missing.to_string().contains("no such label anywhere"),
        "{missing}"
    );
    if !was_booted {
        call(json!({ "type": "shutdown", "udid": udid }))
            .await
            .unwrap();
    }
    sim.drain();
}

async fn helper_socket(frames: Vec<&'static [u8]>) -> (u16, tokio::task::JoinHandle<[u8; 6]>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let helper = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut token = [0u8; 6];
        socket.read_exact(&mut token).await.unwrap();
        for frame in frames {
            socket.write_u32(frame.len() as u32).await.unwrap();
            socket.write_all(frame).await.unwrap();
        }
        token
    });
    (port, helper)
}

type Received = Arc<Mutex<Vec<Vec<u8>>>>;

fn recording_channel() -> (impl FnMut(Vec<u8>) -> bool + Send + 'static, Received) {
    let received = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&received);
    let channel = move |frame| {
        sink.lock().unwrap().push(frame);
        true
    };
    (channel, received)
}

#[tokio::test]
async fn frames_from_the_helpers_socket_reach_the_reader_as_raw_bytes() {
    let (port, helper) = helper_socket(vec![b"first", b"second"]).await;
    let (channel, received) = recording_channel();

    let ended = forward_frames(port, "token".into(), Arc::default(), channel).await;

    assert_eq!(&helper.await.unwrap(), b"token\n");
    assert_eq!(
        *received.lock().unwrap(),
        vec![b"first".to_vec(), b"second".to_vec()]
    );
    assert!(
        matches!(ended, Ended::Stream(_)),
        "the stream ends when the helper closes its socket"
    );
}

#[tokio::test]
async fn the_socket_waits_while_the_reader_is_behind() {
    let frames: Vec<&'static [u8]> = vec![b"frame"; UNREAD_FRAMES as usize + 5];
    let (port, _helper) = helper_socket(frames).await;
    let (channel, received) = recording_channel();
    let read = Arc::new(Progress::default());
    let forwarding = tokio::spawn(forward_frames(
        port,
        "token".into(),
        Arc::clone(&read),
        channel,
    ));
    tokio::time::timeout(Duration::from_secs(30), async {
        while received.lock().unwrap().len() < UNREAD_FRAMES as usize {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("frames up to the limit arrive");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(received.lock().unwrap().len(), UNREAD_FRAMES as usize);
    read.report(UNREAD_FRAMES);
    let ended = forwarding.await.unwrap();
    assert!(matches!(ended, Ended::Stream(_)));
    assert_eq!(
        received.lock().unwrap().len(),
        UNREAD_FRAMES as usize + 5,
        "reading on once the reader catches up"
    );
}

#[test]
fn a_stream_the_helper_cannot_encode_says_so_by_name() {
    let (_, reply) = parse_reply(
        r#"{"id":4,"type":"error","reason":"streamUnavailable","message":"No H.264 encoder."}"#,
    )
    .unwrap();
    assert!(reply.unwrap_err().contains("streamUnavailable"));
}

#[test]
fn lines_that_answer_no_request_are_ignored() {
    assert!(parse_reply(
        r#"{"type":"error","reason":"protocol","message":"Could not read the request"}"#
    )
    .is_none());
    assert!(parse_reply("not json").is_none());
    assert!(parse_reply(r#"{"id":1,"type":"progress"}"#).is_none());
}
