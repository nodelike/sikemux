use super::*;

/// The vector the server's and the core's tests check too.
#[test]
fn registrations_sign_the_text_the_server_checks() {
    let vector: serde_json::Value = serde_json::from_str(include_str!(
        "../../../server/protocol/vectors/registration.json"
    ))
    .expect("the vector is JSON");
    let text = |name: &str| vector[name].as_str().expect("a string").to_owned();
    let bytes: [u8; 32] = hex::decode(text("secretKey"))
        .expect("hex")
        .try_into()
        .expect("32 bytes");
    let key = SecretKey::from_bytes(&bytes);
    assert_eq!(key.public().to_string(), text("key"));
    assert_eq!(
        sign_registration(&key, &text("nonce"), &text("userId")).expect("signs"),
        text("signature")
    );
    assert!(sign_registration(&key, "not a challenge", &text("userId")).is_err());
}

#[test]
fn live_hellos_sign_the_text_the_server_checks() {
    let vector: serde_json::Value =
        serde_json::from_str(include_str!("../../../server/protocol/vectors/live.json"))
            .expect("the vector is JSON");
    let text = |name: &str| vector[name].as_str().expect("a string").to_owned();
    let bytes: [u8; 32] = hex::decode(text("secretKey"))
        .expect("hex")
        .try_into()
        .expect("32 bytes");
    let key = SecretKey::from_bytes(&bytes);
    assert_eq!(key.public().to_string(), text("key"));
    assert_eq!(
        sign_live(&key, &text("nonce")).expect("signs"),
        text("signature")
    );
    assert!(sign_live(&key, "not a challenge").is_err());
    assert!(sign_live(&key, &text("nonce").to_uppercase()).is_err());
}

#[test]
fn push_tokens_sign_the_text_the_server_checks() {
    let vector: serde_json::Value = serde_json::from_str(include_str!(
        "../../../server/protocol/vectors/push-token.json"
    ))
    .expect("the vector is JSON");
    let text = |name: &str| vector[name].as_str().expect("a string").to_owned();
    let bytes: [u8; 32] = hex::decode(text("secretKey"))
        .expect("hex")
        .try_into()
        .expect("32 bytes");
    let key = SecretKey::from_bytes(&bytes);
    assert_eq!(key.public().to_string(), text("key"));
    assert_eq!(
        sign_push(&key, &text("nonce"), &text("tokenSha256")).expect("signs"),
        text("signature")
    );
    assert!(sign_push(&key, "not a challenge", &text("tokenSha256")).is_err());
    assert!(sign_push(&key, &text("nonce"), &text("token")).is_err());
}

#[test]
fn notification_settings_read_as_the_app_writes_them() {
    let prefs = notify_prefs(
        r#"{"needsYou":true,"finished":false,"problems":true,"when":"away","muted":[{"agentId":"chat-7f3a","until":null}]}"#,
    )
    .expect("reads");
    assert!(prefs.needs_you && !prefs.finished && prefs.problems);
    assert_eq!(prefs.when, sikemux_wire::protocol::NotifyWhen::Away);
    assert_eq!(prefs.muted[0].agent_id, "chat-7f3a");
    assert!(notify_prefs(r#"{"when":"sometimes"}"#).is_err());
}

#[test]
fn a_join_ticket_is_sent_only_to_the_host_it_names_from_the_phone_it_names() {
    let vector: serde_json::Value =
        serde_json::from_str(include_str!("../../../server/protocol/vectors/join.json"))
            .expect("the vector is JSON");
    let json = vector["ticket"].to_string();
    let text = |name: &str| {
        vector["ticket"][name]
            .as_str()
            .expect("a string")
            .to_owned()
    };
    let (phone, host) = (text("phone"), text("host"));
    let ticket = read_ticket(&json, &phone, &host).expect("reads");
    assert_eq!(ticket.account, "user_2vectorTest");
    assert!(matches!(
        read_ticket(&json, &host, &host),
        Err(MobileError::Invalid { message }) if message.contains("another phone")
    ));
    assert!(matches!(
        read_ticket(&json, &phone, &phone),
        Err(MobileError::Invalid { message }) if message.contains("another host")
    ));
    assert!(read_ticket("{}", &phone, &host).is_err());
}

#[test]
fn a_backdrop_is_decoded_and_named_inside_its_folder() {
    let (extension, bytes) = decode_data_url("data:image/png;base64,aGk=").unwrap();
    assert_eq!((extension, bytes.as_slice()), ("png", &b"hi"[..]));
    assert!(decode_data_url("data:text/html;base64,aGk=").is_err());
    assert!(decode_data_url("data:image/png;base64,%%%").is_err());
    assert_eq!(
        backdrop_path(Path::new("/b"), "../../etc/passwd", "png"),
        PathBuf::from("/b/______etc_passwd.png")
    );
}

#[test]
fn a_host_that_turns_this_phone_away_is_named_the_older_by_the_newest_it_speaks() {
    let mismatch = |version| {
        MobileError::from(ClientError::VersionMismatch {
            version,
            pid: 1,
            message: String::new(),
        })
    };
    assert!(matches!(
        mismatch(OLDEST_PROTOCOL_VERSION - 1),
        MobileError::Outdated { mac_is_older: true }
    ));
    assert!(matches!(
        mismatch(OLDEST_PROTOCOL_VERSION),
        MobileError::Outdated {
            mac_is_older: false
        }
    ));
}

#[derive(Default)]
struct Recorder {
    calls: Mutex<Vec<String>>,
    fail: bool,
}

impl CoreListener for Recorder {
    fn events(&self, events: Vec<CoreEvent>) -> Result<(), ListenerError> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("events {}", events.len()));
        if self.fail {
            return Err(ListenerError::Failed {
                message: "the app threw".into(),
            });
        }
        Ok(())
    }

    fn closed(&self) -> Result<(), ListenerError> {
        self.calls.lock().unwrap().push("closed".into());
        Ok(())
    }
}

fn chat_event(seq: u64) -> Event {
    Event::Chat {
        agent_id: "agent".into(),
        seq,
        changes: serde_json::json!([]),
    }
}

fn delivered(recorder: &Recorder) -> Vec<String> {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let calls = recorder.calls.lock().unwrap().clone();
        if calls.last().is_some_and(|call| call == "closed") {
            return calls;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the listener never closed"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn events_that_queue_up_reach_the_app_together_and_in_order() {
    let recorder = Arc::new(Recorder::default());
    let latest_view = Arc::new(Mutex::new(None));
    let (deliveries, queue) = mpsc::unbounded_channel();
    let sink = ListenerSink {
        deliveries,
        latest_view: latest_view.clone(),
    };
    sink.event(chat_event(1));
    sink.event(chat_event(2));
    sink.grid(7, b"ab");
    sink.event(chat_event(3));
    sink.closed();
    deliver(
        recorder.clone(),
        queue,
        latest_view,
        Arc::new(AtomicBool::new(true)),
    );
    assert_eq!(delivered(&recorder), ["events 3", "closed"]);
}

#[test]
fn an_app_that_fails_an_event_still_hears_the_rest() {
    let recorder = Arc::new(Recorder {
        fail: true,
        ..Recorder::default()
    });
    let latest_view = Arc::new(Mutex::new(None));
    let (deliveries, queue) = mpsc::unbounded_channel();
    let sink = ListenerSink {
        deliveries,
        latest_view: latest_view.clone(),
    };
    sink.event(chat_event(1));
    sink.event(chat_event(2));
    sink.closed();
    deliver(
        recorder.clone(),
        queue,
        latest_view,
        Arc::new(AtomicBool::new(true)),
    );
    assert_eq!(delivered(&recorder), ["events 2", "closed"]);
}

#[test]
fn multi_server_direct_cache_isolates_self_hosted_servers_and_rejects_invalid_ids() {
    let cloud = parse_server_id(CLOUD_SERVER_ID).expect("cloud id valid");
    let custom = parse_server_id("srv_0123456789abcdef").expect("custom server id valid");
    assert_eq!(direct_cache_file_name(&cloud), "sikemux-direct-hosts.json");
    assert_eq!(
        direct_cache_file_name(&custom),
        "sikemux-direct-hosts-srv_0123456789abcdef.json"
    );
    assert!(parse_server_id("").is_err());
    assert!(parse_server_id("../escape").is_err());
}

#[test]
fn self_hosted_server_device_refuses_empty_relays_for_zero_cloud_egress() {
    let identity = DeviceIdentity::new(new_device_key()).expect("valid generated key");
    let result = RUNTIME
        .as_ref()
        .expect("mobile runtime")
        .block_on(Device::create_for_server(
            "srv_0123456789abcdef".into(),
            identity,
            Vec::new(),
        ));
    assert!(
        result.is_err(),
        "self-hosted server without relays must fail instead of falling back to Cloud relays"
    );
}
