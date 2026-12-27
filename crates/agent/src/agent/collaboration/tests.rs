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
        pending: result.into_iter().collect(),
    }
}

#[tokio::test]
async fn restore_keeps_children_and_unread_results_across_parent_branches() {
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
    assert_eq!(listed.len(), 3);
    assert!(inbox.is_empty(), "opening history must not wake the parent");
    let interrupted = listed
        .iter()
        .find(|subagent| subagent.agent_id == "a_running")
        .expect("interrupted subagent");
    assert_eq!(interrupted.state, State::Interrupted);
    let stored = writer.with_sync(|session| session.list_subagents().expect("list subagents"));
    let running = stored.iter().find(|meta| meta.agent_id == "a_running").expect("running meta");
    assert_eq!(running.status, SubagentStatus::Undelivered);
    let delivery = running.pending.first().expect("interrupted delivery");
    assert!(delivery.text.contains("Interrupted") && inbox.has_message(&delivery.id));
    let suppressed = stored.iter().find(|meta| meta.agent_id == "a_suppressed").expect("suppressed meta");
    assert_eq!(suppressed.status, SubagentStatus::Suppressed);
    assert!(suppressed.pending.is_empty(), "suppressed results must never be resurrected");
    assert!(!inbox.has_message("suppressed_res") && inbox.has_message("discarded_res"));
}

#[tokio::test]
async fn restore_never_replays_a_result_already_saved_by_the_parent() {
    let tmp = TempDir::new("subagent-delivered");
    let (ctx, _cache, _cwd) = make_request_context(&tmp);
    let writer = ctx.handles.session;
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
    assert!(collision.pending.is_empty());
    assert_eq!(collision.status, SubagentStatus::Delivered);
    writer.with_sync(|session| {
        for leaf in ["old_res", "delivered_res", "base"] {
            session.select_branch(leaf, false).unwrap();
            collaboration.restore(session);
            inbox.restore_deferred();
            assert!(inbox.is_empty(), "already delivered on branch {leaf}");
        }
    });
}

#[tokio::test]
async fn followups_share_one_child_history_across_parent_branches() {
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
            question: None,
        }),
    };
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(group.register(slot("z_first"), &cancelled).is_err());
    assert!(!dir.exists());
    assert!(writer.with_sync(|s| s.list_subagents().unwrap().is_empty()));

    group.register(slot("z_first"), &CancellationToken::new()).unwrap();
    let mut child = SessionStore::open(&dir)
        .unwrap()
        .create(&cwd, id.parse().unwrap(), selection, Vec::new())
        .unwrap();
    child.append_message_with_id("one", Message::user("one"), None, None).unwrap();
    ctx.handles.session = SessionWriter::new(child);
    ctx.handles.collaboration = Collaboration { child: Some(id.clone()), ..c.clone() };
    group.lock().get_mut(&id).unwrap().send("two".into()).unwrap();
    let second = inbox.first_user_id().unwrap();
    ctx.handles.steering_inbox = inbox.clone();
    let mut agent = Agent::new(ctx, Arc::default());
    agent.drain_inputs(&mut |_| {}, &CancellationToken::new()).await.unwrap();
    drop(agent);
    assert!(!group.finish_run(&id, RunResult::Completed("ok".into()), None));

    for anchor in ["a_resume", "unstarted"] {
        assert!(group.register(slot(anchor), &cancelled).is_err());
    }
    writer.with_sync(|session| {
        let mut stored = session.list_subagents().unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].status, SubagentStatus::Undelivered);
        let pending = stored[0].pending[0].id.clone();
        stored[0].status = SubagentStatus::Running;
        session.save_subagent(&stored[0]).unwrap();
        c.restore(session);
        let recovered = session.list_subagents().unwrap();
        assert_eq!(recovered[0].pending.len(), 2);
        assert_eq!(recovered[0].pending[0].id, pending);
        assert!(recovered[0].pending[1].text.contains("Interrupted"));
        for anchor in ["a_resume", "z_first", "a_resume"] {
            session.select_branch(anchor, false).unwrap();
            c.restore(session);
            assert_eq!(c.history_target(&id).unwrap().0, dir);
            let child = child_session::history(&dir).unwrap();
            assert_eq!(child.data().entries().last().unwrap().id(), second);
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
                question: None,
            }),
        },
    );
    {
        let mut slots = group.lock();
        let child = slots.get_mut("child").unwrap();
        child.record.visible.state = State::Waiting;
        child.active.as_mut().unwrap().question = Some("Which branch?".into());
    }
    let mut snapshot = String::new();
    c.append_snapshot(&mut snapshot);
    assert!(snapshot.contains("[child] Waiting: task\n  Question: Which branch?"));
    snapshot.clear();
    Collaboration { child: Some("child".into()), ..c.clone() }.append_snapshot(&mut snapshot);
    assert!(snapshot.is_empty());
    for resume in [true, false] {
        let task = writer.with_sync(|_| {
            let worker = Arc::clone(group);
            let task = std::thread::spawn(move || {
                worker.finish_run("child", RunResult::Completed("ok".into()), None)
            });
            let start = std::time::Instant::now();
            while group.lock()["child"].record.status != SubagentStatus::Finalizing {
                assert!(start.elapsed().as_secs() < 5);
                std::thread::yield_now();
            }
            assert!(c.busy());
            if resume {
                group.lock().get_mut("child").unwrap().send("continue".into()).unwrap();
            } else {
                c.stop_all();
            }
            task
        });
        assert_eq!(task.join().unwrap(), resume);
        assert_eq!(c.busy(), resume);
        assert!(inbox.is_empty());
        let rows = writer.with_sync(|s| s.list_subagents().unwrap());
        let mut snapshot = String::new();
        c.append_snapshot(&mut snapshot);
        if resume {
            assert_eq!(rows[0].status, SubagentStatus::Running);
            assert!(rows[0].pending.is_empty());
            assert!(snapshot.contains("[child] Running: task"));
        } else {
            assert!(snapshot.is_empty());
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].status, SubagentStatus::Suppressed);
            assert!(rows[0].pending.is_empty());
        }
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
    child_inbox.delegate("first assignment".into());
    let initial = child_inbox.first_user_id();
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
                question: None,
            }),
        },
    );
    assert!(!group.finish_run("child", RunResult::Failed("unavailable".into()), initial.as_deref()));
    assert!(!c.busy());
    let stored = || writer.with_sync(|s| s.list_subagents().unwrap().pop().unwrap());
    assert_eq!(stored().status, SubagentStatus::Undelivered);
    let delivery = stored().pending.pop().unwrap();
    assert!(inbox.has_message(&delivery.id));
    ctx.handles.collaboration = c;
    ctx.handles.steering_inbox = inbox;
    let mut agent = Agent::new(ctx, Arc::default());
    agent.drain_inputs(&mut |_| {}, &CancellationToken::new()).await.unwrap();
    assert_eq!(stored().status, SubagentStatus::Delivered);
    assert!(writer.with_sync(|s| s.contains_entry_on_any_branch(&delivery.id).unwrap()));
}
