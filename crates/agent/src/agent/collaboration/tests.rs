use super::*;
use crate::agent::Agent;
use crate::agent::tests::{TempDir, make_request_context};
use crate::session::SessionStore;
use model::Message;
use protocol::ModelSelection;

fn test_subagent_meta(
    agent_id: &str,
    anchor: &str,
    status: SubagentStatus,
    result: Option<SubagentDelivery>,
) -> SubagentMeta {
    SubagentMeta {
        agent_id: agent_id.into(),
        anchor: anchor.into(),
        leaf: None,
        visible: VisibleSubagent {
            agent_id: agent_id.into(),
            description: "task".into(),
            selection: ModelSelection {
                provider: "local".into(),
                model: "demo".into(),
                reasoning: None,
            },
            state: State::Running,
            error: None,
            usage: None,
        },
        disabled_modules: Vec::new(),
        allowed_mcp: None,
        status,
        result,
    }
}

#[tokio::test]
async fn subagent_restore_reconciles_interrupted_suppressed_and_discarded_branches() {
    let tmp = TempDir::new("subagent-restore");
    let (ctx, _cache, _cwd) = make_request_context(&tmp);
    let writer = ctx.handles.session;
    writer.with_sync(|session| {
        session
            .append_message_with_id("anchor", Message::user("anchor"), None, None)
            .expect("append anchor");
        let running = test_subagent_meta("a_running", "anchor", SubagentStatus::Finalizing, None);
        session.save_subagent(&running).expect("save running");
        let suppressed = test_subagent_meta(
            "a_suppressed",
            "anchor",
            SubagentStatus::Suppressed,
            Some(SubagentDelivery {
                delivered_ids: Vec::new(),
                repeats: None,
                id: "suppressed_res".into(),
                text: "[a_suppressed] Completed: hidden".into(),
            }),
        );
        session.save_subagent(&suppressed).expect("save suppressed");
        session
            .append_message_with_id("old_only", Message::user("old branch"), None, None)
            .expect("append discarded branch");
        session.select_branch("anchor", false).expect("switch to anchor");
        let discarded = test_subagent_meta(
            "a_discarded",
            "old_only",
            SubagentStatus::Undelivered,
            Some(SubagentDelivery {
                delivered_ids: Vec::new(),
                repeats: None,
                id: "discarded_res".into(),
                text: "[a_discarded] Completed: stale".into(),
            }),
        );
        session.save_subagent(&discarded).expect("save discarded");
    });

    let inbox = SteeringInboxHandle::default();
    let collaboration = Collaboration::root(inbox.clone(), writer.clone(), || {});
    writer.with_sync(|session| collaboration.restore(session));
    let listed = collaboration.list();
    assert_eq!(listed.len(), 2, "discarded branch subagents must not be restored: {listed:?}");
    let interrupted = listed
        .iter()
        .find(|subagent| subagent.agent_id == "a_running")
        .expect("interrupted subagent");
    assert_eq!(interrupted.state, State::Interrupted);
    let stored = writer.with_sync(|session| session.list_subagents().expect("list subagents"));
    let running = stored.iter().find(|meta| meta.agent_id == "a_running").expect("running meta");
    assert_eq!(running.status, SubagentStatus::Undelivered);
    let delivery = running.result.as_ref().expect("interrupted delivery");
    assert!(delivery.text.contains("Interrupted") && inbox.has_message(&delivery.id));
    let suppressed = stored.iter().find(|meta| meta.agent_id == "a_suppressed").expect("suppressed meta");
    assert_eq!(suppressed.status, SubagentStatus::Suppressed);
    assert!(suppressed.result.is_none(), "suppressed results must never be resurrected");
    assert!(!inbox.has_message("suppressed_res") && !inbox.has_message("discarded_res"));
}

#[tokio::test]
async fn subagent_restore_marks_delivered_and_reassigns_results_from_other_branches() {
    let tmp = TempDir::new("subagent-delivered");
    let (mut ctx, _cache, _cwd) = make_request_context(&tmp);
    let writer = ctx.handles.session.clone();
    writer.with_sync(|session| {
        session
            .append_message_with_id("base", Message::user("base"), None, None)
            .expect("append base");
        session
            .append_message_with_id(
                "delivered_res",
                Message::Notification {
                    content: vec![model::ContentBlock::text("done")],
                },
                None,
                None,
            )
            .expect("append delivered result");
        let delivered = test_subagent_meta(
            "a_delivered",
            "base",
            SubagentStatus::Undelivered,
            Some(SubagentDelivery {
                delivered_ids: Vec::new(),
                repeats: None,
                id: "delivered_res".into(),
                text: "[a_delivered] Completed: ok".into(),
            }),
        );
        session.save_subagent(&delivered).expect("save delivered");
        session
            .append_message_with_id(
                "old_res",
                Message::Notification {
                    content: vec![model::ContentBlock::text("old branch")],
                },
                None,
                None,
            )
            .expect("append old branch result");
        session.select_branch("delivered_res", false).expect("discard old branch");
        let collision = test_subagent_meta(
            "a_collision",
            "base",
            SubagentStatus::Undelivered,
            Some(SubagentDelivery {
                delivered_ids: Vec::new(),
                repeats: None,
                id: "old_res".into(),
                text: "[a_collision] Completed: fresh".into(),
            }),
        );
        session.save_subagent(&collision).expect("save collision");
    });

    let inbox = SteeringInboxHandle::default();
    let collaboration = Collaboration::root(inbox.clone(), writer.clone(), || {});
    writer.with_sync(|session| collaboration.restore(session));
    let stored = writer.with_sync(|session| session.list_subagents().expect("list subagents"));
    let delivered = stored.iter().find(|meta| meta.agent_id == "a_delivered").expect("delivered meta");
    assert_eq!(delivered.status, SubagentStatus::Delivered);
    assert!(!inbox.has_message("delivered_res"));
    let collision = stored.iter().find(|meta| meta.agent_id == "a_collision").expect("collision meta");
    let reassigned = collision.result.as_ref().expect("reassigned delivery");
    assert_ne!(reassigned.id, "old_res", "a result ID from another branch must not be reused");
    assert!(inbox.has_message(&reassigned.id));
    assert_eq!(collision.status, SubagentStatus::Undelivered);

    assert_eq!(reassigned.delivered_ids, ["old_res"]);
    ctx.handles.collaboration = collaboration.clone();
    let mut agent = Agent::new(ctx, inbox.clone(), Arc::default());
    inbox.restore_deferred();
    agent
        .drain_inputs(&mut |_| {}, &CancellationToken::new())
        .await
        .expect("commit result on B");
    writer.with_sync(|session| {
        let stored = session.list_subagents().unwrap();
        let meta = stored.iter().find(|meta| meta.agent_id == "a_collision").unwrap();
        assert_eq!(meta.status, SubagentStatus::Delivered);
        assert_eq!(meta.result.as_ref().unwrap().delivered_ids, ["old_res", &reassigned.id]);
        for leaf in ["old_res", &reassigned.id, "old_res"] {
            session.select_branch(leaf, false).unwrap();
            collaboration.restore(session);
            inbox.restore_deferred();
            assert!(inbox.is_empty(), "already delivered on branch {leaf}");
        }
    });
}

#[tokio::test]
async fn resume_preserves_the_child_leaf_for_each_parent_anchor() {
    let tmp = TempDir::new("resume-branch");
    let (mut ctx, _, cwd) = make_request_context(&tmp);
    let writer = ctx.handles.session.clone();
    let id = new_entry_id();
    let c = Collaboration::root(SteeringInboxHandle::default(), writer.clone(), || {});
    let group = c.group.as_ref().unwrap();
    let (dir, selection) = writer.with_sync(|session| {
        for anchor in ["z_first", "a_resume"] {
            session.append_message_with_id(anchor, Message::user(anchor), None, None).unwrap();
        }
        (subagent_dir(session, &id), session.data().latest_selection().clone())
    });
    let inbox = SteeringInboxHandle::default();
    let slot = |anchor| Slot {
        dir: dir.clone(),
        record: test_subagent_meta(&id, anchor, SubagentStatus::Running, None),
        active: Some(Active {
            turn_id: new_entry_id(),
            inbox: inbox.clone(),
            cancel: CancellationToken::new(),
            suppressed: false,
            last_sent: None,
        }),
    };
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(group.register(slot("z_first"), false, &cancelled).is_err());
    assert!(!dir.exists());
    assert!(writer.with_sync(|s| s.list_subagents().unwrap().is_empty()));

    group.register(slot("z_first"), false, &CancellationToken::new()).unwrap();
    let mut child = SessionStore::open(&dir)
        .unwrap()
        .create(&cwd, id.parse().unwrap(), selection, Vec::new())
        .unwrap();
    child.append_message_with_id("one", Message::user("one"), None, None).unwrap();
    ctx.handles.session = SessionWriter::new(child);
    ctx.handles.collaboration = Collaboration { child: Some(id.clone()), ..c.clone() };
    group.lock().get_mut(&id).unwrap().send("two".into(), Some("a_resume".into())).unwrap();
    let second = inbox.first_user().unwrap().0;
    let mut agent = Agent::new(ctx, inbox.clone(), Arc::default());
    agent.drain_inputs(&mut |_| {}, &CancellationToken::new()).await.unwrap();
    drop(agent);
    assert!(!group.finish_run(&id, RunResult::Completed("ok".into()), Some(second.clone()), None));

    for anchor in ["a_resume", "unstarted"] {
        assert!(group.register(slot(anchor), true, &cancelled).is_err());
    }
    writer.with_sync(|session| {
        assert_eq!(session.list_subagents().unwrap().len(), 2);
        for (anchor, leaf) in [
            ("a_resume", second.as_str()),
            ("z_first", "one"),
            ("a_resume", second.as_str()),
        ] {
            session.select_branch(anchor, false).unwrap();
            c.restore(session);
            assert_eq!(c.history_target(&id).unwrap().0, dir);
            let child = child_session::history(&dir).unwrap();
            assert_eq!(child.data().entries().last().unwrap().id(), leaf);
        }
    });
}

#[tokio::test]
async fn finalizing_accepts_followups_and_honors_suppression_until_the_last_write() {
    let tmp = TempDir::new("finish-run");
    let (ctx, _, cwd) = make_request_context(&tmp);
    let writer = ctx.handles.session;
    let inbox = SteeringInboxHandle::default();
    let c = Collaboration::root(inbox.clone(), writer.clone(), || {});
    let group = c.group.as_ref().unwrap();
    let child_inbox = SteeringInboxHandle::default();
    group.lock().insert(
        "child".into(),
        Slot {
            dir: cwd,
            record: test_subagent_meta("child", "base", SubagentStatus::Running, None),
            active: Some(Active {
                turn_id: new_entry_id(),
                inbox: child_inbox.clone(),
                cancel: CancellationToken::new(),
                suppressed: false,
                last_sent: None,
            }),
        },
    );
    for resume in [true, false] {
        let task = writer.with_sync(|_| {
            let worker = Arc::clone(group);
            let task = std::thread::spawn(move || {
                worker.finish_run("child", RunResult::Completed("ok".into()), Some("leaf".into()), None)
            });
            let start = std::time::Instant::now();
            while group.lock()["child"].record.status != SubagentStatus::Finalizing {
                assert!(start.elapsed().as_secs() < 5);
                std::thread::yield_now();
            }
            assert!(c.busy());
            if resume {
                group
                    .lock()
                    .get_mut("child")
                    .unwrap()
                    .send("continue".into(), Some("next".into()))
                    .unwrap();
            } else {
                c.stop_all();
            }
            task
        });
        assert_eq!(task.join().unwrap(), resume);
        assert_eq!(c.busy(), resume);
        assert!(inbox.is_empty());
        let rows = writer.with_sync(|s| s.list_subagents().unwrap());
        let previous = rows.iter().find(|r| r.anchor == "base").unwrap();
        assert_eq!(previous.leaf.as_deref(), Some("leaf"));
        assert_eq!(previous.status, SubagentStatus::Undelivered);
        let meta = rows.iter().find(|r| r.anchor == "next").unwrap();
        assert_eq!(
            meta.status,
            if resume {
                SubagentStatus::Running
            } else {
                SubagentStatus::Suppressed
            }
        );
        assert!(meta.result.is_none());
        assert_eq!(child_inbox.has_user_input(), resume);
        child_inbox.clear();
    }
}

#[tokio::test]
async fn unconsumed_assignment_is_not_a_followup_and_delivery_waits_for_parent_commit() {
    let tmp = TempDir::new("child-prepare");
    let (mut ctx, _, cwd) = make_request_context(&tmp);
    let writer = ctx.handles.session.clone();
    let inbox = SteeringInboxHandle::default();
    let c = Collaboration::root(inbox.clone(), writer.clone(), || {});
    let group = c.group.as_ref().unwrap();
    let child_inbox = SteeringInboxHandle::default();
    child_inbox.delegate("first assignment".into(), None);
    let initial = child_inbox.first_user().map(|(id, _)| id);
    group.lock().insert(
        "child".into(),
        Slot {
            dir: cwd,
            record: test_subagent_meta("child", "base", SubagentStatus::Running, None),
            active: Some(Active {
                turn_id: new_entry_id(),
                inbox: child_inbox,
                cancel: CancellationToken::new(),
                suppressed: false,
                last_sent: None,
            }),
        },
    );
    assert!(!group.finish_run("child", RunResult::Failed("unavailable".into()), None, initial.as_deref()));
    assert!(!c.busy());
    let stored = || writer.with_sync(|s| s.list_subagents().unwrap().pop().unwrap());
    assert_eq!(stored().status, SubagentStatus::Undelivered);
    let delivery = stored().result.unwrap();
    assert!(inbox.has_message(&delivery.id));
    ctx.handles.collaboration = c;
    let mut agent = Agent::new(ctx, inbox, Arc::default());
    agent.drain_inputs(&mut |_| {}, &CancellationToken::new()).await.unwrap();
    assert_eq!(stored().status, SubagentStatus::Delivered);
    assert!(writer.with_sync(|s| s.contains_entry_on_active_branch(&delivery.id)));
}
