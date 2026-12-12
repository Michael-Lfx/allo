use super::common::{
    MockReply, PromptGate, RouterMockServer, temp_dir, wait_idle, wait_until,
};
use flowy_agent_core::{PendingCard, WorkAccessMode};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use super::super::*;

struct Phase2Harness {
    root: PathBuf,
    data: PathBuf,
    hold: Arc<(Mutex<bool>, Condvar)>,
    rel: Arc<(Mutex<bool>, Condvar)>,
    srv: RouterMockServer,
}

impl Phase2Harness {
    fn new(tag: &str, hold_on: Option<&'static str>) -> Self {
        let root =
            crate::local_path::resolve_safe_local_dir(&temp_dir(tag)).unwrap();
        let data = root.join("data");
        std::fs::create_dir_all(
            data.join(crate::session_attachments::COMPOSER_STAGED_DIR),
        )
        .unwrap();
        let hold = Arc::new((Mutex::new(false), Condvar::new()));
        let rel = Arc::new((Mutex::new(false), Condvar::new()));
        let (hc, rc) = (Arc::clone(&hold), Arc::clone(&rel));
        let srv = RouterMockServer::start(
            PromptGate::new(),
            Arc::new(move |req, _| {
                if hold_on.is_some_and(|m| req.last_user.contains(m)) {
                    *hc.0.lock().unwrap() = true;
                    hc.1.notify_all();
                    drop(
                        rc.1.wait_while(rc.0.lock().unwrap(), |r| !*r).unwrap(),
                    );
                }
                MockReply::Text("ok".into())
            }),
        );
        Self {
            root,
            data,
            hold,
            rel,
            srv,
        }
    }

    fn open(&self, online: bool) -> AgentHandle {
        let h = if online {
            AgentHandle::with_config(self.data.clone(), self.srv.config())
        } else {
            AgentHandle::new(self.data.clone())
        };
        while h.is_initializing() {
            thread::sleep(Duration::from_millis(5));
        }
        h
    }

    fn wait_hold(&self) {
        let g = self.hold.0.lock().unwrap();
        drop(self.hold.1.wait_while(g, |e| !*e).unwrap());
    }

    fn release(&self) {
        *self.rel.0.lock().unwrap() = true;
        self.rel.1.notify_all();
    }

    fn stage(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let p = self
            .data
            .join(crate::session_attachments::COMPOSER_STAGED_DIR)
            .join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    fn att_dir(&self, sid: &str) -> PathBuf {
        self.data
            .join(crate::session_attachments::SESSION_ATTACHMENTS_DIR)
            .join(sid)
    }

    fn eng(h: &AgentHandle) -> Arc<flowy_agent_core::Engine> {
        h.inner.engine.lock().unwrap().clone().unwrap()
    }

    fn sub(
        h: &AgentHandle,
        id: u128,
        sid: Option<&str>,
        s: PromptSubmission,
    ) -> Result<String, &'static str> {
        let g = h.context_generation();
        h.submit_router_submission_if_active(id, s, sid, g, None)
    }

    fn chat(h: &AgentHandle, id: u128, sid: &str, t: &str) {
        let g = h.context_generation();
        h.submit_router_chat_if_active(id, t, Some(sid), g, None)
            .unwrap();
    }

    fn drain(h: &AgentHandle, sid: &str, min: usize) {
        wait_until(
            Duration::from_secs(15),
            || {
                let ok =
                    h.inner.engine.lock().unwrap().clone().is_some_and(|e| {
                        e.session(sid).is_some_and(|r| {
                            !r.status.is_busy()
                                && r.pending_router_followups.is_empty()
                                && r.messages.len() >= min
                        })
                    });
                ok && !h.session_status(sid).is_busy()
            },
            "session drained",
        );
    }
}

fn p2_att(p: &Path, name: &str, staged: bool) -> AttachmentReference {
    let mime = if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) {
        "image/png"
    } else {
        "text/plain"
    };
    AttachmentReference {
        path: p.into(),
        mime: mime.into(),
        display_name: name.into(),
        byte_len: 10,
        staged,
    }
}

fn p2_paste(id: &str, p: &Path, prev: Option<&str>) -> ContextReference {
    ContextReference::PastedSnippet {
        staging_id: id.into(),
        staged_path: Some(p.into()),
        byte_len: 19,
        line_count: 1,
        preview: prev.map(str::to_owned),
    }
}

fn p2_quote(
    role: flowy_agent_core::PromptQuoteRole,
    ex: &str,
    id: Option<&str>,
    img: Option<PathBuf>,
) -> flowy_agent_core::PromptQuote {
    flowy_agent_core::PromptQuote {
        role,
        excerpt: ex.into(),
        source_message_id: id.map(str::to_owned),
        attachment_summary: img.as_ref().map(|_| "1 staged image".into()),
        preview_image: img,
    }
}

fn assert_p2_pair(
    lines: &[ChatLine],
    uid: &str,
    sub: &PromptSubmission,
    aid: &str,
) {
    let u = lines.iter().any(|l| matches!(l, ChatLine::User { message_id: Some(m), submission: Some(s), .. } if m == uid && s.as_ref() == sub));
    let a = lines.iter().any(|l| matches!(l, ChatLine::Assistant { message_id: Some(m), .. } if m == aid));
    assert!(
        u && a,
        "missing user/assistant persisted metadata: {lines:?}"
    );
}

#[test]
fn submission_and_message_ids_persist_across_live_reload_and_cold_rebuild() {
    use flowy_agent_core::PromptQuoteRole::Assistant;
    let h = Phase2Harness::new("phase2-4paths", None);
    let ext = h.root.join("ext");
    std::fs::create_dir_all(&ext).unwrap();
    let png = h.stage("quote_shot.png", b"\x89PNG\r\n\x1a\nimg");
    let paste = h.stage("paste-p2.txt", b"PROMOTED_PASTE_BODY");
    let (doc, prev) = (ext.join("user_brief.txt"), ext.join("prev.png"));
    std::fs::write(&doc, "EXTERNAL_USER_DOC").unwrap();
    std::fs::write(&prev, b"\x89PNG\r\n\x1a\nprev").unwrap();

    let sub = PromptSubmission {
        text: "check quoted".into(),
        display_text: Some("check quoted".into()),
        references: vec![p2_paste("p2", &paste, Some("PROMOTED_PASTE_BODY"))],
        attachments: vec![
            p2_att(&png, "quote_shot.png", true),
            p2_att(&doc, "user_brief.txt", false),
        ],
        quote: Some(p2_quote(Assistant, "prev", Some("a-prev-99"), Some(prev))),
        ..Default::default()
    };

    // Path 1: Live submit + promotion + persisted submission & ids.
    let (rid, uid, aid, ps) = {
        let ha = h.open(true);
        let rid = ha.create_router_session().unwrap();
        Phase2Harness::sub(&ha, 91001, Some(&rid), sub).unwrap();
        wait_idle(&ha, &rid, "turn 1");
        let sd = h.att_dir(&rid);
        let (pp, pt) = (sd.join("quote_shot.png"), sd.join("paste-p2.txt"));
        assert!(
            flowy_core::fs::is_file(&pp)
                && flowy_core::fs::is_file(&pt)
                && !flowy_core::fs::exists(&png).unwrap_or(false)
                && !flowy_core::fs::exists(&paste).unwrap_or(false)
        );
        assert!(
            flowy_core::fs::is_file(&doc)
                && !flowy_core::fs::exists(sd.join("user_brief.txt"))
                    .unwrap_or(false)
        );
        let rec = Phase2Harness::eng(&ha).session(&rid).unwrap();
        assert_eq!(rec.messages.len(), 2);
        let ps = rec.messages[0].submission.clone().unwrap();
        assert!(
            ps.attachments[0].path == pp
                && ps.attachments[1].path == doc
                && ps.quote.is_some()
        );
        assert_eq!(
            ps.references[0],
            p2_paste("p2", &pt, Some("PROMOTED_PASTE_BODY"))
        );
        let (u, a) = (rec.messages[0].id.clone(), rec.messages[1].id.clone());
        assert_p2_pair(&ha.session_lines(&rid), &u, &ps, &a);
        (rid, u, a, ps)
    };

    // Path 3: Reload backfill from history.json when index.json lacks metadata.
    let mut idx = crate::index::SessionIndex::load(&h.data).unwrap();
    for l in idx.sessions.iter_mut().flat_map(|s| s.lines.iter_mut()) {
        match l {
            ChatLine::User {
                message_id: m,
                submission: s,
                ..
            } => (*m, *s) = (None, None),
            ChatLine::Assistant { message_id: m, .. } => *m = None,
            _ => {}
        }
    }
    idx.save(&h.data).unwrap();
    assert_p2_pair(&h.open(true).session_lines(&rid), &uid, &ps, &aid);

    // Path 4: Cold rebuild when index.json is deleted.
    std::fs::remove_file(crate::index::SessionIndex::path(&h.data)).unwrap();
    assert_p2_pair(&h.open(true).session_lines(&rid), &uid, &ps, &aid);

    // Legacy history.json + index.json without new fields load cleanly as None.
    let lroot = h.root.join("legacy");
    let lhist = flowy_agent_core::SessionIndex::path(&lroot);
    std::fs::create_dir_all(lhist.parent().unwrap()).unwrap();
    std::fs::write(&lhist, r#"{"version":1,"active":"s-leg","sessions":[{"id":"s-leg","title":"Legacy","titled":true,"updated_at":50,"status":{"kind":"completed"},"messages":[{"id":"lu1","role":"user","content":[{"type":"text","text":"old q"}],"source":{"kind":"user"}},{"id":"la1","role":"assistant","content":[{"type":"text","text":"old a"}],"source":{"kind":"model","provider":"flowy","model":"m"}}]}]}"#).unwrap();
    std::fs::write(crate::index::SessionIndex::path(&lroot), r#"{"active":"s-leg","sessions":[{"id":"s-leg","title":"Legacy","updated_at":50,"lines":[{"kind":"user","text":"old q"},{"kind":"assistant","text":"old a"}]}]}"#).unwrap();
    let leg = AgentHandle::with_config(lroot, h.srv.config());
    while leg.is_initializing() {
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        Phase2Harness::eng(&leg).session("s-leg").unwrap().messages[0]
            .submission,
        None
    );
    let l0 = &leg.session_lines("s-leg")[0];
    assert!(
        matches!(l0, ChatLine::User { message_id: Some(m), submission: None, .. } if m == "lu1")
    );
}

#[test]
fn submission_persists_across_disambiguation_pending_followup_and_acceptance_queue()
 {
    use flowy_agent_core::PromptQuoteRole::{Assistant, User};
    let h = Phase2Harness::new("phase2-suspend-resume", Some("hold turn 1"));
    let has_msg = |ha: &AgentHandle, sid: &str, txt: &str| {
        let rec = Phase2Harness::eng(ha).session(sid).unwrap();
        rec.messages.iter().any(|m| {
            m.submission
                .as_ref()
                .is_some_and(|s| s.text == txt && s.quote.is_some())
        })
    };
    let has_u = |ha: &AgentHandle, sid: &str, want: &str| {
        ha.session_lines(sid).iter().any(|l| matches!(l, ChatLine::User { text, message_id: Some(_), submission: Some(s) } if text == want && s.quote.is_some()))
    };

    // Path 2A: PendingCard::Disambiguation park -> cold rebuild -> resolve.
    let dpng = h.stage("disambig.png", b"PNG-DISAMBIG");
    let (hid, oid, cid) = {
        let ha = h.open(true);
        let hid = ha.create_home_session().unwrap();
        ha.submit_chat(7701, "create report.docx and deck.pptx")
            .unwrap();
        wait_idle(&ha, &hid, "home turn 1");
        let rec = Phase2Harness::eng(&ha).session(&hid).unwrap();
        let oid = rec.work_contract.as_ref().unwrap().objects[0]
            .object_id
            .clone();
        let dsub = PromptSubmission {
            text: "adjust scope".into(),
            display_text: Some("adjust scope".into()),
            attachments: vec![p2_att(&dpng, "disambig.png", true)],
            quote: Some(p2_quote(User, "quoted scope", None, None)),
            ..Default::default()
        };
        let req = submit::TargetedSubmitRequest {
            explicit_session_id: Some(&hid),
            text: "adjust scope",
            structured_submission: Some(dsub),
            submission: Some(7702),
            reply_to_object_id: Some("nonexistent-object-id"),
            ..Default::default()
        };
        ha.inner.submit_request_locked(req).unwrap();
        let pro = h.att_dir(&hid).join("disambig.png");
        assert!(
            !flowy_core::fs::exists(&dpng).unwrap_or(false)
                && flowy_core::fs::is_file(&pro)
        );
        let cards = ha.session_pending_cards(&hid);
        let PendingCard::Disambiguation {
            card_id,
            submission: Some(sb),
            ..
        } = &cards[0]
        else {
            panic!("{cards:?}");
        };
        assert!(sb.attachments[0].path == pro && sb.quote.is_some());
        (hid, oid, card_id.clone())
    };
    std::fs::remove_file(crate::index::SessionIndex::path(&h.data)).unwrap();
    {
        let re = h.open(true);
        let cards = re.session_pending_cards(&hid);
        assert!(matches!(
            cards.as_slice(),
            [PendingCard::Disambiguation {
                submission: Some(_),
                ..
            }]
        ));
        assert!(has_u(&re, &hid, "adjust scope"));
        re.apply_card_action(CardAction::ResolveCard {
            session_id: hid.clone(),
            card_id: cid,
            selection: CardSelection::Disambiguate {
                object_ids: vec![oid],
            },
        })
        .unwrap();
        wait_idle(&re, &hid, "disambig resolved");
        assert!(has_msg(&re, &hid, "adjust scope"));
    }

    // Path 2B: PendingRouterFollowup queue while Router is busy -> drain.
    let fpng = h.stage("followup.png", b"PNG-FOLLOWUP");
    {
        let ha = h.open(true);
        let rid = ha.create_router_session().unwrap();
        Phase2Harness::chat(&ha, 7801, &rid, "hold turn 1");
        h.wait_hold();
        let fsub = PromptSubmission {
            text: "queued followup".into(),
            display_text: Some("queued followup".into()),
            attachments: vec![p2_att(&fpng, "followup.png", true)],
            quote: Some(p2_quote(Assistant, "queued quote", None, None)),
            ..Default::default()
        };
        Phase2Harness::sub(&ha, 7802, Some(&rid), fsub).unwrap();
        assert!(!flowy_core::fs::exists(&fpng).unwrap_or(false));
        let q = Phase2Harness::eng(&ha).pending_router_followups(&rid);
        let qsub = q[0].submission.as_ref().unwrap();
        assert!(
            q.len() == 1
                && qsub.quote.is_some()
                && qsub.attachments[0].path.starts_with(h.att_dir(&rid))
        );
        h.release();
        Phase2Harness::drain(&ha, &rid, 4);
        assert!(
            has_msg(&ha, &rid, "queued followup")
                && has_u(&ha, &rid, "queued followup")
        );
    }

    // Path 2C: AcceptanceQueue offline accept_deferred_router_submission -> drain.
    let drid = {
        let off = h.open(false);
        let rid = off.create_router_session().unwrap();
        let qsub = PromptSubmission {
            quote: Some(p2_quote(
                Assistant,
                "deferred quote-only",
                Some("a-def"),
                None,
            )),
            ..Default::default()
        };
        let r = off.accept_deferred_router_submission(&rid, qsub).unwrap();
        assert!(r.text == "> deferred quote-only" && r.submission.is_some());
        rid
    };
    let on = h.open(false);
    on.set_autonomous_drain(true);
    on.apply_config(h.srv.config()).unwrap();
    Phase2Harness::drain(&on, &drid, 2);
    let m0 = Phase2Harness::eng(&on).session(&drid).unwrap().messages[0]
        .submission
        .clone()
        .unwrap();
    assert_eq!(m0.quote.unwrap().excerpt, "deferred quote-only");
    assert!(has_u(&on, &drid, "> deferred quote-only"));
    assert!(on.session_lines(&drid).iter().any(|l| matches!(
        l,
        ChatLine::Assistant {
            message_id: Some(_),
            ..
        }
    )));
}

#[test]
fn delete_session_attachment_cleanup_positive_and_hostile() {
    let h = Phase2Harness::new("phase2-delete-cleanup", Some("hold busy"));
    let ext = h.root.join("external_keep.txt");
    std::fs::write(&ext, "KEEP_ME").unwrap();
    let ha = h.open(true);
    let mk = |sid: &str, name: &str| {
        let d = h.att_dir(sid);
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join(name);
        std::fs::write(&f, "bytes").unwrap();
        f
    };
    let disp = |rid: &str, brief: &str, req: &str| {
        let r = super::router::DispatchWorkRequest {
            brief: brief.into(),
            requested_mode: Some(WorkAccessMode::ReadOnly),
            request_id: Some(req.into()),
            completes_request: true,
            ..Default::default()
        };
        ha.inner.dispatch_work_from_router(rid, r).unwrap()
    };

    let (r_ok, other) = (
        ha.create_router_session().unwrap(),
        ha.create_router_session().unwrap(),
    );
    let w_ok = disp(&r_ok, "child", "del-ok-1");
    let (pr, pc, po) = (
        mk(&r_ok, "p.png"),
        mk(&w_ok.work_id, "c.png"),
        mk(&other, "o.png"),
    );
    ha.delete_session(&r_ok).unwrap();
    assert!(
        !flowy_core::fs::exists(pr.parent().unwrap()).unwrap_or(false)
            && !flowy_core::fs::exists(pc.parent().unwrap()).unwrap_or(false)
            && flowy_core::fs::is_file(&po)
            && flowy_core::fs::is_file(&ext)
    );

    let rf = ha.create_router_session().unwrap();
    let (w1, w2) = (disp(&rf, "c1", "del-f-1"), disp(&rf, "c2", "del-f-2"));
    let (prf, pw1, pw2) = (
        mk(&rf, "p.png"),
        mk(&w1.work_id, "w1.png"),
        mk(&w2.work_id, "w2.png"),
    );
    ha.set_after_first_child_deleted_hook(Some(Arc::new(|_, _| {
        Err("notice.session_storage_failed")
    })));
    assert_eq!(ha.delete_session(&rf), Err("notice.session_storage_failed"));
    ha.set_after_first_child_deleted_hook(None);
    assert!(
        flowy_core::fs::is_file(&prf)
            && flowy_core::fs::is_file(&pw1)
            && flowy_core::fs::is_file(&pw2)
    );

    let rb = ha.create_router_session().unwrap();
    let pb = mk(&rb, "busy.png");
    Phase2Harness::chat(&ha, 7901, &rb, "hold busy");
    h.wait_hold();
    assert!(ha.delete_session(&rb).is_err() && flowy_core::fs::is_file(&pb));
    h.release();
    wait_idle(&ha, &rb, "busy router released");
}

#[test]
fn failed_submit_and_new_session_rollback_preserve_composer_staged_drafts() {
    let h = Phase2Harness::new("phase2-submit-rollback", Some("hold full"));
    let png = h.stage("rollback.png", b"PNG-KEEP-ME");
    let paste = h.stage("paste-rb.txt", b"PASTE-KEEP-ME");
    let missing = h
        .data
        .join(crate::session_attachments::COMPOSER_STAGED_DIR)
        .join("missing.png");
    let ha = h.open(true);

    let bad = PromptSubmission {
        text: "partial".into(),
        attachments: vec![
            p2_att(&png, "rollback.png", true),
            p2_att(&missing, "missing.png", true),
        ],
        ..Default::default()
    };
    assert!(Phase2Harness::sub(&ha, 92001, None, bad).is_err());
    assert!(ha.list_sessions().is_empty() && flowy_core::fs::is_file(&png));

    let rid = ha.create_router_session().unwrap();
    Phase2Harness::chat(&ha, 92002, &rid, "hold full");
    h.wait_hold();
    for i in 0..super::work_events::MAX_ROUTER_FOLLOWUPS {
        Phase2Harness::chat(&ha, 92010 + i as u128, &rid, &format!("fill {i}"));
    }
    let retry = PromptSubmission {
        text: "retryable".into(),
        references: vec![p2_paste("paste-rb", &paste, None)],
        attachments: vec![p2_att(&png, "rollback.png", true)],
        ..Default::default()
    };
    assert_eq!(
        Phase2Harness::sub(&ha, 92099, Some(&rid), retry.clone()),
        Err("notice.router_queue_full")
    );
    let adir = h.att_dir(&rid);
    assert!(
        flowy_core::fs::is_file(&png)
            && flowy_core::fs::is_file(&paste)
            && !flowy_core::fs::exists(&adir).unwrap_or(false)
    );

    h.release();
    Phase2Harness::drain(&ha, &rid, 0);
    Phase2Harness::sub(&ha, 92100, Some(&rid), retry).unwrap();
    wait_idle(&ha, &rid, "retried turn settled");
    assert!(
        !flowy_core::fs::exists(&png).unwrap_or(false)
            && !flowy_core::fs::exists(&paste).unwrap_or(false)
            && flowy_core::fs::is_file(adir.join("rollback.png"))
            && flowy_core::fs::is_file(adir.join("paste-rb.txt"))
    );
}

const VALID_1X1_PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x02\x00\x00\x00\x90wS\xde\x00\x00\x00\x0cIDAT\x08\xd7c\xf8\xcf\xc0\x00\x00\x03\x01\x01\x00\x18\xdd\x8d\xb0\x00\x00\x00\x00IEND\xaeB`\x82";

fn vision_root(tag: &str, name: &str) -> (PathBuf, PathBuf) {
    let r = crate::local_path::resolve_safe_local_dir(&temp_dir(tag)).unwrap();
    let stg = r.join(crate::session_attachments::COMPOSER_STAGED_DIR);
    std::fs::create_dir_all(&stg).unwrap();
    let p = stg.join(name);
    std::fs::write(&p, VALID_1X1_PNG).unwrap();
    (r, p)
}

#[test]
fn router_to_worker_vision_propagation_isolation_and_http_400_fallback() {
    let (root, draft) = vision_root("router-worker-vision", "chart.png");
    let att_dir =
        root.join(crate::session_attachments::SESSION_ATTACHMENTS_DIR);
    let vdir = att_dir.join("victim-session");
    std::fs::create_dir_all(&vdir).unwrap();
    let vpng = vdir.join("secret.png");
    std::fs::write(&vpng, VALID_1X1_PNG).unwrap();

    let attempts = Arc::new(AtomicUsize::new(0));
    let ah = Arc::clone(&attempts);
    let srv = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(move |req, _| {
            if req.last_user.contains("probe 400") {
                return if ah.fetch_add(1, Ordering::SeqCst) == 0 {
                    assert_eq!(req.last_user_image_urls.len(), 1);
                    let b = r#"{"error":{"type":"invalid_request_error","message":"image_url is not supported"}}"#;
                    MockReply::HttpStatus(400, b.into())
                } else {
                    assert_eq!(req.last_user_image_urls, Vec::<String>::new());
                    MockReply::Text("recovered 400".into())
                };
            }
            if !req.tool_names.iter().any(|t| t == "dispatch_work") {
                return MockReply::Text("worker saw".into());
            }
            if req.last_tool_result.is_some() {
                return MockReply::Text("dispatched".into());
            }
            if req.last_user.contains("analyze chart") {
                let a = json!({"brief": "w inspect", "requested_mode": "read_only"});
                return MockReply::ToolCalls(vec![(
                    "c1".into(),
                    "dispatch_work".into(),
                    a,
                )]);
            }
            MockReply::Text("ack".into())
        }),
    );
    let mut cfg = srv.config();
    cfg.supports_vision = Some(true);
    let ha = AgentHandle::with_config(root.clone(), cfg);
    ha.set_autonomous_drain(true);
    let rid = ha.create_router_session().unwrap();
    let sub_of = |t: &str, a: Vec<AttachmentReference>| PromptSubmission {
        text: t.into(),
        attachments: a,
        ..Default::default()
    };

    // 1. Cross-session isolation + Router -> Worker propagation.
    let bad = sub_of("steal", vec![p2_att(&vpng, "secret.png", true)]);
    let err = Phase2Harness::sub(&ha, 93000, Some(&rid), bad);
    assert_eq!(err, Err("notice.session_storage_failed"));
    let ok_a = vec![
        p2_att(&draft, "chart.png", true),
        p2_att(&vpng, "secret.png", false),
    ];
    Phase2Harness::sub(&ha, 93001, Some(&rid), sub_of("analyze chart", ok_a))
        .unwrap();
    wait_idle(&ha, &rid, "vision router");
    wait_until(
        Duration::from_secs(15),
        || {
            ha.child_works(&rid)
                .first()
                .is_some_and(|w| w.state == ChildWorkState::Completed)
                && !ha.session_status(&rid).is_busy()
        },
        "worker settled",
    );
    let wid = ha.child_works(&rid)[0].work_id.clone();

    let rec = srv.recorded();
    let ok_u = |u: &[String]| {
        u.len() == 1 && u[0].starts_with("data:image/png;base64,")
    };
    let rr = rec
        .iter()
        .find(|r| r.last_user.contains("analyze chart"))
        .unwrap();
    let wr = rec
        .iter()
        .find(|r| r.last_user.contains("w inspect"))
        .unwrap();
    assert!(ok_u(&rr.last_user_image_urls) && ok_u(&wr.last_user_image_urls));

    let eng = Phase2Harness::eng(&ha);
    for sid in [&rid, &wid] {
        let s = eng.session(sid).unwrap();
        let imgs: Vec<_> = s
            .messages
            .iter()
            .flat_map(|m| m.content.iter())
            .filter_map(|b| match b {
                flowy_agent_core::ContentBlock::Image {
                    path,
                    display_name,
                    ..
                } => Some((
                    path.to_string_lossy().into_owned(),
                    display_name.as_str(),
                )),
                _ => None,
            })
            .collect();
        assert!(imgs.len() == 1 && imgs[0].1 == "chart.png");
        assert!(!imgs[0].0.starts_with(r"\\?\") && imgs[0].0.contains(&rid));
    }
    let hp = flowy_agent_core::SessionIndex::path(&root);
    let raw = std::fs::read_to_string(&hp).unwrap();
    assert!(!raw.contains("data:image") && !raw.contains("iVBORw0KGgo"));

    // 2. Real HTTP 400 triggers single text-only fallback retry.
    let pro = att_dir.join(&rid).join("chart.png");
    let s400 = sub_of("probe 400", vec![p2_att(&pro, "chart.png", true)]);
    Phase2Harness::sub(&ha, 93002, Some(&rid), s400).unwrap();
    wait_idle(&ha, &rid, "400 fallback");
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert!(eng.session(&rid).unwrap().messages.iter().any(|m| {
        m.role == flowy_agent_core::Role::Assistant
            && m.text().contains("recovered 400")
    }));

    // 3. Non-vision route sends Phase 1 text path reference without image_url.
    let mut nv = srv.config();
    nv.supports_vision = Some(false);
    *lock(&ha.inner.config) = nv;
    let snv = sub_of("text-only check", vec![p2_att(&pro, "chart.png", true)]);
    Phase2Harness::sub(&ha, 93003, Some(&rid), snv).unwrap();
    wait_idle(&ha, &rid, "non-vision");
    let all = srv.recorded();
    let nr = all
        .iter()
        .find(|r| r.last_user.contains("text-only check"))
        .unwrap();
    assert_eq!(nr.last_user_image_urls, Vec::<String>::new());
    assert!(nr.last_user.contains("[SubmissionContext]"));
}

#[test]
fn cancel_router_followup_blocks_toctou_dispatch_and_text_updates_heartbeat() {
    use flowy_agent_core::TurnObserver as _;

    let h = Phase2Harness::new("pr4-cancel-toctou", Some("hold first"));
    let ha = h.open(true);
    let rid = ha.create_router_session().unwrap();

    // 1. UiObserver::text clears stale tool/thinking heartbeat to "writing" and bumps updated_at.
    {
        let mut live = lock(&ha.inner.state.live);
        let session = live.get_mut(&rid).expect("live router");
        session.updated_at = 1;
        session.heartbeat = Some(BranchHeartbeat {
            current_action: "web_fetch: https://example.com".into(),
            last_completed: Some("read_file".into()),
            next_check_hint: Some("awaiting result of web_fetch".into()),
            awaiting_evidence: true,
            ..BranchHeartbeat::default()
        });
        drop(live);
    }
    let observer = super::observer::UiObserver {
        state: Arc::clone(&ha.inner.state),
    };
    observer.text(&rid, "streaming answer");
    let (hb, updated_at) = {
        let live = lock(&ha.inner.state.live);
        let session = live.get(&rid).expect("live router");
        let res = (
            session.heartbeat.clone().expect("heartbeat"),
            session.updated_at,
        );
        drop(live);
        res
    };
    assert_eq!(hb.current_action, "writing");
    assert_eq!(hb.next_check_hint, None);
    assert!(!hb.awaiting_evidence);
    assert!(updated_at > 1);

    // 2. Hold turn 1 busy, enqueue 2 follow-ups, cancel #1 atomically, verify TOCTOU rejection.
    Phase2Harness::chat(&ha, 94000, &rid, "hold first");
    h.wait_hold();
    Phase2Harness::chat(&ha, 94001, &rid, "cancel me");
    Phase2Harness::chat(&ha, 94002, &rid, "keep running me");
    let queued = ha.pending_router_followups(&rid);
    assert_eq!(queued.len(), 2);
    let cancel_id = queued[0].submission_id.clone();
    let keep_id = queued[1].submission_id.clone();

    let removed = ha
        .cancel_router_followup(&rid, &cancel_id)
        .expect("cancel #1")
        .expect("removed #1");
    assert_eq!(removed.text, "cancel me");
    assert_eq!(
        ha.cancel_router_followup(&rid, &cancel_id)
            .expect("idempotent"),
        None
    );
    assert_eq!(
        ha.pending_router_followups(&rid)
            .iter()
            .map(|f| f.submission_id.as_str())
            .collect::<Vec<_>>(),
        vec![keep_id.as_str()]
    );

    // 3. Simulated TOCTOU: inbox flush that peeked #1 before cancellation MUST be rejected
    // inside `dispatch` once #1 is gone from `pending_router_followups`.
    let toctou = ha.inner.submit_message_targeted(
        Some(&rid),
        "cancel me",
        Some(94001),
        None,
        None,
        Some(ResumedSubmission {
            skip_contract_evolve: true,
            bypass_busy_queue: true,
            expected_pending_followup_id: Some(cancel_id),
            ..ResumedSubmission::default()
        }),
    );
    assert_eq!(toctou, Err(RECEIPT_SUPERSEDED_ERR));

    // 4. Release hold -> #2 drains and runs cleanly; #1 is never committed.
    h.release();
    Phase2Harness::drain(&ha, &rid, 0);
    assert_eq!(
        ha.cancel_router_followup(&rid, &keep_id)
            .expect("already dispatched"),
        None
    );
    let history = ha.chat_history();
    assert!(
        history
            .rows
            .iter()
            .any(|row| matches!(row, ChatLine::User { text, .. } if text == "keep running me"))
    );
    assert!(!history.rows.iter().any(
        |row| matches!(row, ChatLine::User { text, .. } if text == "cancel me")
    ));
}
