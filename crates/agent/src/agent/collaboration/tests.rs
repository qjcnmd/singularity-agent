use super::*;
use crate::agent::Agent;
use crate::agent::tests::{TempDir, make_request_context};
use crate::session::SessionStore;
use model::Message;
use protocol::ModelSelection;

fn test_subagent_meta(agent_id: &str, state: State, result: Option<SubagentDelivery>) -> SubagentMeta {
    SubagentMeta {
        last_result_id: None,
        visible: VisibleSubagent {
            agent_id: agent_id.into(),
            description: "task".into(),
            selection: ModelSelection {
                provider: "local".into(),
                model: "demo".into(),
                reasoning: None,
            },
            state,
            activity: None,
            error: None,
            usage: None,
        },
        disabled_modules: Vec::new(),
        allowed_mcp: None,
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
        let running = test_subagent_meta("a_running", State::Waiting, None);
        session.save_subagent(&running).expect("save running");
        session
            .append_message_with_id("old_only", Message::user("old branch"), None, None)
            .expect("append discarded branch");
        let discarded = test_subagent_meta(
            "a_discarded",
            State::Completed,
            Some(SubagentDelivery {
                id: "discarded_res".into(),
                text: "[a_discarded] Completed: stale".into(),
            }),
        );
        session.save_subagent(&discarded).expect("save discarded");
        session.select_branch("anchor", false).expect("switch to anchor");
    });

    let inbox = SteeringInboxHandle::default();
    let collaboration = Collaboration::root(inbox.clone(), writer.clone(), || {});
    writer.with_sync(|session| collaboration.restore(session));
    let listed = collaboration.list();
    assert_eq!(listed.len(), 2);
    assert!(inbox.is_empty(), "opening history must not wake the parent");
    let interrupted = listed
        .iter()
        .find(|subagent| subagent.agent_id == "a_running")
        .expect("interrupted subagent");
    assert_eq!(interrupted.state, State::Interrupted);
    let stored = writer.with_sync(|session| session.list_subagents().expect("list subagents"));
    let running = stored.iter().find(|meta| meta.visible.agent_id == "a_running").expect("running meta");
    assert_eq!(running.visible.state, State::Interrupted);
    let delivery = running.pending.first().expect("interrupted delivery");
    assert!(delivery.text.contains("Interrupted") && inbox.has_message(&delivery.id));
    assert!(inbox.has_message("discarded_res"));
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
            State::Completed,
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
            State::Completed,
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
    assert_eq!(stored.len(), 2);
    assert!(stored.iter().all(|meta| meta.pending.is_empty()));
    assert!(!inbox.has_message("delivered_res"));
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
    let slot = || Slot {
        dir: dir.clone(),
        record: test_subagent_meta(&id, State::Running, None),
        active: Some(Active {
            live: Default::default(),
            turn_id: new_entry_id(),
            inbox: inbox.clone(),
            cancel: CancellationToken::new(),
            stop_source: None,
            last_message: None,
        }),
    };
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(group.register(slot(), &cancelled).is_err());
    assert!(!dir.exists());
    assert!(writer.with_sync(|s| s.list_subagents().unwrap().is_empty()));

    group.register(slot(), &CancellationToken::new()).unwrap();
    let mut child = SessionStore::open(&dir)
        .unwrap()
        .create(&cwd, id.parse().unwrap(), selection, Vec::new())
        .unwrap();
    child.append_message_with_id("one", Message::user("one"), None, None).unwrap();
    ctx.handles.session = SessionWriter::new(child);
    ctx.handles.collaboration = Collaboration { child: Some(id.clone()), ..c.clone() };
    {
        let mut slots = group.lock();
        let slot = slots.get_mut(&id).unwrap();
        slot.record.visible.state = State::Waiting;
        slot.active.as_mut().unwrap().last_message = Some("Which branch?".into());
        slot.send("two".into()).unwrap();
        assert_eq!(slot.record.visible.state, State::Running);
        assert!(slot.active.as_ref().unwrap().last_message.is_none());
    }
    let second = inbox.first_user_id().unwrap();
    ctx.handles.steering_inbox = inbox.clone();
    let mut agent = Agent::new(ctx, Arc::default());
    agent.drain_inputs(&mut |_| {}, &CancellationToken::new()).await.unwrap();
    drop(agent);
    assert!(!group.finish_run(&id, RunResult::Completed("ok".into()), None));

    assert!(group.register(slot(), &cancelled).is_err());
    writer.with_sync(|session| {
        let mut stored = session.list_subagents().unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].visible.state, State::Completed);
        let pending = stored[0].pending[0].id.clone();
        stored[0].visible.state = State::Running;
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
    for (source, expected) in [
        (StopSource::User, "Stopped by the user."),
        (StopSource::Parent, "Stopped"),
    ] {
        group.register(slot(), &CancellationToken::new()).unwrap();
        c.stop(&id, source).unwrap();
        assert!(!group.finish_run(&id, RunResult::Stopped, None));
        let stopped = writer.with_sync(|s| s.list_subagents().unwrap().pop().unwrap());
        assert_eq!(stopped.pending[0].text, format!("[{id}] {expected}"));
    }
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
            record: test_subagent_meta("child", State::Running, None),
            active: Some(Active {
                live: Default::default(),
                turn_id: new_entry_id(),
                inbox: child_inbox.clone(),
                cancel: CancellationToken::new(),
                stop_source: None,
                last_message: None,
            }),
        },
    );
    let mut tools = Vec::new();
    group.observe(
        "child",
        AgentEvent::Turn(TurnEvent::ItemUpdated {
            item: HistoryItem::Tool {
                id: "tool".into(),
                status: protocol::ToolStatus::Running,
                name: "bash".into(),
                args: serde_json::json!({"command":"private", "description":"check"}),
                result: None,
                todos: None,
            },
        }),
        &mut tools,
    );
    assert_eq!(
        c.list()[0].activity,
        Some(SubagentActivity::Tool {
            name: "bash".into(),
            args: serde_json::json!({"description":"check"})
        })
    );
    assert!(group.finish_run("child", RunResult::Background("ready".into()), None));
    assert_eq!(c.list()[0].activity, Some(SubagentActivity::Background));
    assert!(c.busy());
    let report = writer.with_sync(|s| s.list_subagents().unwrap().pop().unwrap());
    assert_eq!(report.visible.state, State::Running);
    assert_eq!(report.visible.activity, None);
    assert_eq!(report.pending[0].text, "[child] Completed: ready");
    assert!(inbox.has_message(&report.pending[0].id));
    writer.with_sync(|s| c.mark_delivered(s, "child", &report.pending[0].id));
    inbox.clear();
    for (run, resume, unread) in [
        (RunResult::Completed("ok".into()), true, 0),
        (RunResult::Failed("unavailable".into()), true, 1),
        (RunResult::Interrupted, true, 2),
        (RunResult::Stopped, false, 2),
    ] {
        let task = writer.with_sync(|_| {
            let worker = Arc::clone(group);
            let task = std::thread::spawn(move || worker.finish_run("child", run, None));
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
        let rows = writer.with_sync(|s| s.list_subagents().unwrap());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].visible.state, if resume { State::Running } else { State::Stopped });
        assert_eq!(rows[0].pending.len(), unread);
        assert_eq!(inbox.is_empty(), unread == 0);
        assert!(rows[0].pending.iter().all(|delivery| inbox.has_message(&delivery.id)));
        assert_eq!(child_inbox.has_user_input(), resume);
        child_inbox.clear();
    }
    c.shutdown().await.unwrap();
    for (run, expected) in [
        (RunResult::Failed("provider failed".into()), Ok(())),
        (
            RunResult::CleanupFailed("process still running".into()),
            Err("[child] Failed: process still running".to_owned()),
        ),
    ] {
        let cancel = CancellationToken::new();
        group.lock().get_mut("child").unwrap().active = Some(Active {
            live: Default::default(),
            turn_id: new_entry_id(),
            inbox: child_inbox.clone(),
            cancel: cancel.clone(),
            stop_source: None,
            last_message: None,
        });
        let (result, resumed) = tokio::join!(c.shutdown(), async {
            cancel.cancelled().await;
            group.finish_run("child", run, None)
        });
        assert!(!resumed);
        assert_eq!(result, expected);
    }
    c.shutdown().await.unwrap();
    let reopened = SteeringInboxHandle::default();
    let restored = Collaboration::root(reopened.clone(), writer.clone(), || {});
    writer.with_sync(|session| restored.restore(session));
    let stored = writer.with_sync(|s| s.list_subagents().unwrap().pop().unwrap());
    assert_eq!(stored.pending.len(), 2);
    assert!(stored.pending[0].text.contains("Failed: unavailable"));
    assert!(stored.pending[1].text.contains("Interrupted"));
    assert!(stored.pending.iter().all(|delivery| reopened.has_message(&delivery.id)));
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
            record: test_subagent_meta("child", State::Running, None),
            active: Some(Active {
                live: Default::default(),
                turn_id: new_entry_id(),
                inbox: child_inbox,
                cancel: CancellationToken::new(),
                stop_source: None,
                last_message: None,
            }),
        },
    );
    assert!(!group.finish_run("child", RunResult::Failed("unavailable".into()), initial.as_deref()));
    assert!(!c.busy());
    let stored = || writer.with_sync(|s| s.list_subagents().unwrap().pop().unwrap());
    assert_eq!(stored().visible.state, State::Failed);
    let delivery = stored().pending.pop().unwrap();
    assert!(inbox.has_message(&delivery.id));
    ctx.handles.collaboration = c;
    ctx.handles.steering_inbox = inbox;
    let mut agent = Agent::new(ctx, Arc::default());
    agent.drain_inputs(&mut |_| {}, &CancellationToken::new()).await.unwrap();
    assert!(stored().pending.is_empty());
    assert!(writer.with_sync(|s| s.contains_entry_on_any_branch(&delivery.id).unwrap()));
}
