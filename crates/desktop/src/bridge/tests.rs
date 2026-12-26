use super::{decode_base64, decode_data_url_bytes, encode_base64};

#[test]
fn base64_and_data_url_roundtrip_and_reject_invalid() {
    for raw in [
        b"".as_slice(),
        b"f",
        b"fo",
        b"foo",
        b"foob",
        b"fooba",
        b"foobar",
        &[0, 1, 254, 255],
    ] {
        let encoded = encode_base64(raw);
        assert_eq!(decode_base64(&encoded).unwrap(), raw);
        let url = format!("data:image/png;base64,{encoded}");
        assert_eq!(decode_data_url_bytes(&url).unwrap(), raw);
    }
    assert!(decode_base64("abc").is_err());
    assert!(decode_base64("ab$d").is_err());
    assert!(decode_data_url_bytes("not-a-url").is_err());
    assert!(decode_data_url_bytes("data:text/plain,hello").is_err());
    assert!(decode_data_url_bytes("image/png;base64,Zm9v").is_err());
    assert!(decode_data_url_bytes("data:;base64,Zm9v").is_err());
}

#[test]
fn stream_queue_wakes_once_per_drain_and_preserves_order() {
    use super::{Bridge, BridgeEvent};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    let root = std::env::temp_dir().join(format!("singularity-bridge-{}", uuid::Uuid::now_v7()));
    let wakes = Arc::new(AtomicUsize::new(0));
    let wake_count = Arc::clone(&wakes);
    let bridge = Bridge::start_in(
        &root.join("home"),
        true,
        Some(Arc::new(move || {
            wake_count.fetch_add(1, Ordering::Relaxed);
        })),
    )
    .expect("start embedded server");
    let add_workspace = |name: &str| {
        let path = root.join(name);
        std::fs::create_dir(&path).expect("create workspace");
        bridge
            .runtime
            .as_ref()
            .unwrap()
            .block_on(bridge.server.add_workspace(path.to_string_lossy().into_owned()))
            .expect("add workspace");
    };
    add_workspace("a");
    add_workspace("b");
    assert_eq!(wakes.load(Ordering::Relaxed), 1);
    {
        let stream = bridge.stream.lock().unwrap();
        assert_eq!(stream.max_capacity(), 4096);
        assert_eq!(stream.len(), 2, "only UI polling consumes stream frames");
    }
    bridge.queue().push_event(BridgeEvent::DirectoryPicked(None));
    assert_eq!(wakes.load(Ordering::Relaxed), 1);
    let drained = bridge.poll();
    assert_eq!(drained.len(), 3);
    assert!(matches!(drained[0], BridgeEvent::DirectoryPicked(None)));
    assert!(matches!(&drained[1], BridgeEvent::Stream(envelope) if envelope.revision == 1));
    assert!(matches!(&drained[2], BridgeEvent::Stream(envelope) if envelope.revision == 2));
    assert!(bridge.poll().is_empty());
    add_workspace("c");
    assert_eq!(wakes.load(Ordering::Relaxed), 2);

    let mut store = crate::state::AppStore::new(false, 1280.0);
    let now = std::time::Instant::now();
    store.poll_bridge(&bridge, now);
    assert_eq!(bridge.stream.lock().unwrap().len(), 1);
    let (bootstrap, draft_keys) =
        bridge.runtime.as_ref().unwrap().block_on(bridge.server.bootstrap_desktop()).unwrap();
    add_workspace("d");
    bridge.queue().push_event(BridgeEvent::Bootstrap { result: Ok(bootstrap), draft_keys });
    assert_eq!(wakes.load(Ordering::Relaxed), 3);
    assert!(store.poll_bridge(&bridge, now));
    assert_eq!(store.workspaces().len(), 4);
    assert_eq!(bridge.stream.lock().unwrap().len(), 0);

    store.pending.latest_read_id = Some(12);
    add_workspace("e");
    store.poll_bridge(&bridge, now);
    assert_eq!(bridge.stream.lock().unwrap().len(), 1);
    assert_eq!(store.workspaces().len(), 4);
    bridge.queue().push_event(BridgeEvent::SessionRead {
        request_id: 12,
        session_id: "deselected".into(),
        result: Err(protocol::RpcError::new("no longer selected")),
    });
    assert_eq!(wakes.load(Ordering::Relaxed), 5);
    assert!(store.poll_bridge(&bridge, now));
    assert_eq!(store.workspaces().len(), 5);
    assert_eq!(bridge.stream.lock().unwrap().len(), 0);
    drop(bridge);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn draft_writes_and_removals_survive_immediate_shutdown_in_submission_order() {
    use super::Bridge;
    use serde_json::json;

    let root = std::env::temp_dir().join(format!("singularity-drafts-{}", uuid::Uuid::now_v7()));
    let bridge = Bridge::start_in(&root, true, None).unwrap();
    for i in 0..100 {
        bridge.save_draft(i.to_string(), 1, json!({"text": "first"}));
        bridge.save_draft(i.to_string(), 2, json!({"text": "second"}));
    }
    bridge.remove_drafts(vec!["0".into()]);
    bridge.save_instructions(None, "first".into(), 1);
    bridge.read_instructions(None);
    bridge.save_instructions(None, "second".into(), 2);
    bridge.read_instructions(None);
    bridge.shutdown();
    let reads: Vec<_> = bridge
        .poll_rpc()
        .into_iter()
        .filter_map(|event| match event {
            super::BridgeEvent::InstructionsRead { result, .. } => Some(result.unwrap().content),
            _ => None,
        })
        .collect();
    assert_eq!(reads, ["first", "second"]);
    drop(bridge);
    let bridge = Bridge::start_in(&root, true, None).unwrap();
    let runtime = bridge.runtime.as_ref().unwrap();
    for i in 0..100 {
        let saved = runtime.block_on(bridge.server.read_draft(i.to_string())).unwrap();
        assert_eq!(saved, (i != 0).then(|| json!({"text": "second"})));
    }
    drop(bridge);
    let _ = std::fs::remove_dir_all(root);
}
