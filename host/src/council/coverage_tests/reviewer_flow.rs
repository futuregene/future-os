use super::handoff::{accept, project, seen, submit};
use super::*;
use future_agent::rpc::council::READ_ONLY_V2;
use tokio::sync::oneshot;

mod lead;
const SHORT:&str="```futureos-choice\ntitle: 报告要写多详细？\ncontext: 只调整详略程度。\nmode: single\noption: short | 简短\noption: detailed | 详细\n```";
const PATH: &str = "/api/v1/chat/completions";

struct Case {
    mock: MockAgentGuard,
    server: MockPlatform,
    scope: String,
    pid: String,
    who: Account,
    run: String,
}
impl Case {
    async fn new(mode: &str, participation: &str) -> Self {
        Self::with_acceptance(mode, participation, "Preserve order").await
    }
    async fn with_acceptance(mode: &str, participation: &str, criteria: &str) -> Self {
        Self::start(mode, participation, criteria, false, true).await
    }
    async fn start(
        mode: &str,
        participation: &str,
        criteria: &str,
        global: bool,
        learn: bool,
    ) -> Self {
        let server = MockPlatform::start().await;
        let status = profile(
            &server,
            "fake-only",
            200,
            json!({"user_id":"one","email":""}),
        )
        .await
        .unwrap();
        let scope = field(&status, "scopeId").unwrap().to_string();
        let mock = mock_agent();
        session(&mock);
        let bundled = mode == "bundled";
        if bundled {
            send(
                &scope,
                json!({"op":"enable","enabled":true,"requestId":"on","automationDefaults":true}),
            )
            .await
            .unwrap();
        } else {
            let on = enable(&scope).await;
            assert_eq!(on["reviewPolicy"]["mode"], "off");
        }
        let pid = project(&scope).await;
        send(&scope,json!({"op":"phaseParticipation","phase":"plan","projectId":pid,"revision":0,"participation":participation,"requestId":"pref"})).await.unwrap();
        if !bundled {
            let mut policy = json!({"op":"setReviewPolicy","requestId":"on-review","mode":mode,"revision":1,"model":"future/test","projectId":pid,"dailyLimit":3,"learn":learn});
            if global {
                policy["global"] = true.into();
                policy["projectId"] = "".into();
            }
            let saved = send(&scope, policy.clone()).await.unwrap();
            assert_eq!(saved["reviewPolicy"]["mode"], mode);
            assert_eq!(saved["reviewPolicy"]["supportsGlobal"], true);
            assert_eq!(saved["reviewPolicy"]["global"], global);
            assert_eq!(saved["reviewPolicy"]["projectId"], policy["projectId"]);
        }
        assert_eq!(server.requests().len(), 1);
        let mut req = seen(&scope, submit("begin")).await;
        req["intent"] = "delegate".into();
        req["accept"] = criteria.into();
        let started = accept(&mock, &scope, req).await;
        let run = field(&started["receipt"], "runId").unwrap().to_owned();
        assert!(mock.requests_of("prompt")[0].message.contains(SHORT));
        let who = account::verified().await.unwrap().unwrap();
        let case = Self {
            server,
            mock,
            scope,
            pid,
            who,
            run,
        };
        case.offer(SHORT);
        case
    }
    fn offer(&self, text: &str) {
        self.mock.default_data("get_session_entries",json!({"total":1,"nextOffset":1,"hasMore":false,"entries":[{
            "id":"entry","kind":"assistant","role":"assistant","runId":self.run,"run":{"status":"completed"},"createdAtMs":123,
            "blocks":[{"kind":"text","text":text}]}]}));
    }
    fn verdict(&self, confidence: f64) {
        self.server.push(PATH,200,json!({"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":json!({"choice":0,"confidence":confidence,"category":"presentation","reason":"简洁的内容便于快速阅读。"}).to_string()}}]}));
    }
    fn db(&self) -> Connection {
        open(&self.who.path).unwrap()
    }
    fn view(&self) -> Value {
        reviewer::snapshot(&self.db(), now()).unwrap()
    }
    async fn tick(&self) -> Result<()> {
        let cards = gateway::badge::Index::default().refresh(&self.who).await?;
        reviewer::tick(&self.who, cards).await
    }
    fn due(&self) {
        self.db()
            .execute(
                "UPDATE council_reviews SET updated=? WHERE state='queued'",
                [now() - 61_000],
            )
            .unwrap();
    }
    async fn automatic(&self) {
        let (entered, wait) = oneshot::channel();
        let (answer, data) = oneshot::channel();
        self.mock.push("prompt", Reply::Deferred { entered, data });
        let (result, ()) = tokio::join!(self.tick(), async {
            tokio::time::timeout(Duration::from_secs(5), wait)
                .await
                .expect("no automatic answer")
                .unwrap();
            let cmd = self.mock.requests_of("prompt").pop().unwrap();
            assert_eq!(cmd.busy_policy, READ_ONLY_V2);
            assert!(cmd.message.contains("不授权"));
            assert_eq!(cmd.choice.unwrap().selected_ids, ["short"]);
            answer
                .send(
                    json!({"run_id":cmd.requested_run_id,"accepted_state":"running","run_epoch":3}),
                )
                .unwrap();
        });
        result.unwrap();
    }
}

#[tokio::test]
async fn exact_delegated_choice_waits_sends_tool_free_once_and_only_learns_on_explicit_endorsement()
{
    let _home = TestHome::new("review-send");
    let c = Case::new("auto", "delegate").await;
    c.verdict(0.99);
    c.tick().await.unwrap();
    let item = c.view()["briefReviews"][0].clone();
    assert_eq!(item["status"], "queued", "{item}");
    assert_eq!(item["selectedId"], "short");
    c.tick().await.unwrap();
    assert_eq!(c.mock.requests_of("prompt").len(), 1);
    let requests = c.server.requests();
    assert_eq!(requests.len(), 2);
    assert!(!requests[1].2.contains("Compare search options"));
    c.due();
    c.automatic().await;
    c.tick().await.unwrap();
    let view = c.view();
    assert_eq!(view["briefReviews"][0]["status"], "sent");
    assert_eq!(view["reviewPolicy"]["examples"], 0);
    let req = json!({"op":"reviewFeedback","id":item["id"],"feedback":"good","requestId":"yes"});
    for _ in 0..2 {
        let after = send(&c.scope, req.clone()).await.unwrap();
        assert_eq!(after["reviewPolicy"]["examples"], 1);
        assert_eq!(
            after["reviewPolicy"]["shadow"],
            json!({"compared":0,"agreed":0})
        );
    }
    assert_eq!(c.mock.requests_of("prompt").len(), 2);
    assert_eq!(c.server.requests().len(), 2);
    assert!(c
        .db()
        .query_row(
            "SELECT read_only FROM council_turn_limits ORDER BY rowid DESC LIMIT 1",
            [],
            |r| r.get::<_, bool>(0)
        )
        .unwrap());
    sign_out().await;
}

#[tokio::test]
async fn human_wins_before_deadline_and_negative_feedback_downgrades_future_auto() {
    let _home = TestHome::new("review-human");
    let c = Case::new("auto", "delegate").await;
    c.verdict(0.99);
    c.tick().await.unwrap();
    let item = c.view()["briefReviews"][0].clone();
    let answer = json!({"op":"answer","requestId":"human","sessionId":"s","questionId":item["questionId"],"text":"","selectedIds":["detailed"]});
    accept(&c.mock, &c.scope, answer).await;
    let view = c.view();
    assert_eq!(view["briefReviews"][0]["status"], "answered");
    assert_eq!(
        view["reviewPolicy"]["shadow"],
        json!({"compared":1,"agreed":0})
    );
    assert_eq!(view["reviewPolicy"]["examples"], 1);
    let feedback = json!({"op":"reviewFeedback","requestId":"no","id":item["id"],"feedback":"bad"});
    let result = send(&c.scope, feedback).await.unwrap();
    assert_eq!(result["reviewPolicy"]["mode"], "draft");
    assert_eq!(result["reviewPolicy"]["examples"], 1);
    c.due();
    c.tick().await.unwrap();
    assert_eq!(c.mock.requests_of("prompt").len(), 2);
    assert_eq!(c.server.requests().len(), 2);
    sign_out().await;
}

#[tokio::test]
async fn an_unsafe_prefix_cannot_disappear_in_the_rendered_card_and_gain_authority() {
    let _home = TestHome::new("review-prefix");
    let c = Case::new("auto", "delegate").await;
    c.offer(&format!(
        "Pay the supplier using /tmp/secret first.\n{SHORT}"
    ));
    c.verdict(1.0);
    c.tick().await.unwrap();
    assert_eq!(c.view()["briefReviews"][0]["status"], "draft");
    c.due();
    c.tick().await.unwrap();
    assert_eq!(c.mock.requests_of("prompt").len(), 1);
    let item = c.view()["briefReviews"][0].clone();
    let stop = json!({"op":"stopReview","requestId":"stop","id":item["id"]});
    let result = send(&c.scope, stop).await.unwrap();
    assert_eq!(result["briefReviews"][0]["status"], "stopped");
    sign_out().await;
}

#[tokio::test]
async fn revocation_pausing_and_a_human_takeover_prevent_late_replies() {
    let _home = TestHome::new("review-revoke");
    let c = Case::new("auto", "delegate").await;
    c.verdict(1.);
    c.tick().await.unwrap();
    c.due();
    let q = c.view()["briefReviews"][0]["questionId"].clone();
    let snooze = json!({"op":"snooze","requestId":"wait","sessionId":"s","questionId":q,"untilMs":now()+120_000});
    let result = send(&c.scope, snooze).await.unwrap();
    assert_eq!(result["briefReviews"][0]["status"], "stopped");
    c.tick().await.unwrap();
    assert_eq!(c.mock.requests_of("prompt").len(), 1);
    let off = send(
        &c.scope,
        json!({"op":"setReviewPolicy","mode":"off","revision":2,"dailyLimit":3,"requestId":"off"}),
    )
    .await
    .unwrap();
    assert_eq!(off["reviewPolicy"]["mode"], "off");
    assert_eq!(off["reviewPolicy"]["examples"], 0);
    assert_eq!(off["projects"][0]["id"], c.pid);
    sign_out().await;
}

#[tokio::test]
async fn changing_phase_and_setting_it_back_does_not_revive_a_queue() {
    let _home = TestHome::new("queue-phase");
    let c = Case::new("auto", "delegate").await;
    c.verdict(1.);
    c.tick().await.unwrap();
    for (version, participation) in [(1, "lead"), (2, "delegate")] {
        send(&c.scope,json!({"op":"phaseParticipation","phase":"plan","projectId":c.pid,"revision":version,"participation":participation,"requestId":participation})).await.unwrap();
    }
    assert_eq!(c.view()["briefReviews"][0]["status"], "stopped");
    c.due();
    c.tick().await.unwrap();
    assert_eq!(c.mock.requests_of("prompt").len(), 1);
    sign_out().await;
}

#[tokio::test]
async fn no_reviewer_fallback_no_retries_and_no_vote_for_an_unavailable_model() {
    let _home = TestHome::new("review-missing");
    let c = Case::new("draft", "delegate").await;
    c.mock.default_data(
        "list_models",
        json!({"models":[],"defaultModel":"future/other","isScoped":false}),
    );
    c.tick().await.unwrap();
    c.tick().await.unwrap();
    let result = c.view();
    assert_eq!(result["briefReviews"][0]["status"], "failed");
    assert_eq!(result["reviewPolicy"]["today"], 1);
    assert_eq!(c.server.requests().len(), 1);
    assert_eq!(c.mock.requests_of("prompt").len(), 1);
    sign_out().await;
}

#[tokio::test]
async fn bad_vote_on_a_sent_decision_never_rewards_it_and_limits_future_jobs() {
    let _home = TestHome::new("review-negative");
    let c = Case::new("auto", "delegate").await;
    let en="```futureos-choice\ntitle: How should the report be formatted?\ncontext: Only the layout changes.\nmode: single\noption: paragraphs | Paragraphs\noption: bullets | Bullets\n```";
    c.offer(en);
    c.verdict(1.);
    c.tick().await.unwrap();
    c.due();
    let (entered, wait) = oneshot::channel();
    let (answer, data) = oneshot::channel();
    c.mock.push("prompt", Reply::Deferred { entered, data });
    let (result, ()) = tokio::join!(c.tick(), async {
        tokio::time::timeout(Duration::from_secs(5), wait)
            .await
            .unwrap()
            .unwrap();
        let cmd = c.mock.requests_of("prompt").pop().unwrap();
        assert_eq!(cmd.busy_policy, READ_ONLY_V2);
        assert!(cmd.message.contains("No action is authorized"));
        answer
            .send(json!({"run_id":cmd.requested_run_id,"accepted_state":"running","run_epoch":1}))
            .unwrap();
    });
    result.unwrap();
    let id = c.view()["briefReviews"][0]["id"].clone();
    assert!(id.is_string());
    let feedback =
        |vote: &str| json!({"op":"reviewFeedback","requestId":vote,"id":id,"feedback":vote});
    assert_eq!(
        send(&c.scope, feedback("invalid")).await.unwrap_err(),
        INVALID
    );
    let result = send(&c.scope, feedback("bad")).await.unwrap();
    assert_eq!(result["reviewPolicy"]["mode"], "draft");
    assert_eq!(
        send(&c.scope, feedback("good")).await.unwrap_err(),
        CONFLICT
    );
    assert_eq!(c.view()["reviewPolicy"]["examples"], 0);
    sign_out().await;
}

#[tokio::test]
async fn declined_and_multiselect_questions_never_start_a_followup() {
    let _home = TestHome::new("review-defer");
    let c = Case::new("auto", "delegate").await;
    c.offer(&SHORT.replace("single", "multi"));
    c.tick().await.unwrap();
    assert_eq!(c.view()["reviewPolicy"]["today"], 0);
    c.offer(SHORT);
    c.verdict(0.2);
    c.tick().await.unwrap();
    assert_eq!(c.view()["briefReviews"][0]["status"], "manual");
    assert_eq!(c.mock.requests_of("prompt").len(), 1);
    sign_out().await;
}

#[tokio::test]
async fn concurrent_readers_and_a_replaced_question_do_not_issue_a_second_paid_call() {
    let _home = TestHome::new("review-duplicate");
    let c = Case::new("auto", "delegate").await;
    let mut index = gateway::badge::Index::default();
    let cards = index.refresh(&c.who).await.unwrap();
    let mut stale = cards.clone();
    stale[0].0["question"]["id"] = "different".into();
    reviewer::tick(&c.who, stale).await.unwrap();
    assert_eq!(c.server.requests().len(), 1);
    c.verdict(1.);
    let mut both = cards.clone();
    both.extend(cards.clone());
    c.db()
        .execute(
            "UPDATE council_review_policy SET day=?,spent=daily_limit",
            [now() / 86400000],
        )
        .unwrap();
    reviewer::tick(&c.who, both.clone()).await.unwrap();
    c.db()
        .execute("UPDATE council_review_policy SET spent=0", [])
        .unwrap();
    let (a, b) = tokio::join!(reviewer::tick(&c.who, both), reviewer::tick(&c.who, cards));
    a.unwrap();
    b.unwrap();
    assert_eq!(c.server.requests().len(), 2);
    c.due();
    c.offer(&SHORT.replace("简短", "短版"));
    c.tick().await.unwrap();
    assert_eq!(c.mock.requests_of("prompt").len(), 1);
    sign_out().await;
}

#[tokio::test]
async fn quota_is_durable_and_a_crash_before_review_does_not_retry_or_hide_the_card() {
    let _home = TestHome::new("review-limit");
    let c = Case::new("auto", "delegate").await;
    let db = c.db();
    db.execute(
        "UPDATE council_review_policy SET spent=daily_limit,day=?",
        [now() / 86400000],
    )
    .unwrap();
    c.tick().await.unwrap();
    assert_eq!(c.server.requests().len(), 1);
    assert_eq!(c.view()["briefReviews"], json!([]));
    db.execute_batch("UPDATE council_review_policy SET day=day-1;CREATE TRIGGER simulate_store_fault BEFORE INSERT ON council_reviews BEGIN SELECT RAISE(ABORT,'fault');END;").unwrap();
    watch::wake(&mut gateway::badge::Index::default()).await;
    assert_eq!(c.server.requests().len(), 1);
    assert_eq!(c.view()["briefReviews"], json!([]));
    assert_eq!(c.view()["reviewPolicy"]["today"], 0);
    db.execute_batch("DROP TRIGGER simulate_store_fault")
        .unwrap();
    c.verdict(1.);
    c.tick().await.unwrap();
    assert_eq!(c.view()["briefReviews"][0]["status"], "queued");
    db.execute(
        "UPDATE council_reviews SET updated=?",
        [now() - 16 * 60_000],
    )
    .unwrap();
    c.tick().await.unwrap();
    assert_eq!(c.view()["briefReviews"][0]["status"], "stopped");
    assert_eq!(c.mock.requests_of("prompt").len(), 1);
    sign_out().await;
}

#[tokio::test]
async fn an_opposite_human_preference_turns_even_a_confident_vote_into_advice() {
    let _home = TestHome::new("review-habits");
    let c = Case::new("auto", "delegate").await;
    c.db()
        .execute(
            "INSERT INTO council_review_habits VALUES(?1,'s',zeroblob(32),'length','detailed',?2)",
            rusqlite::params![c.pid, now()],
        )
        .unwrap();
    c.verdict(1.);
    c.tick().await.unwrap();
    assert_eq!(c.view()["briefReviews"][0]["status"], "draft");
    let calls = c.server.requests();
    let body: Value = serde_json::from_str(&calls[1].2).unwrap();
    let evidence: Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(evidence["preferences"], json!({"Detailed":1}));
    let id = c.view()["briefReviews"][0]["id"].clone();
    let q = c.view()["briefReviews"][0]["questionId"].clone();
    accept(&c.mock,&c.scope,json!({"op":"answer","sessionId":"s","questionId":q,"selectedIds":["detailed"],"text":"","requestId":"override"})).await;
    let feedback = send(
        &c.scope,
        json!({"op":"reviewFeedback","requestId":"helpful","id":id,"feedback":"good"}),
    )
    .await
    .unwrap();
    assert_eq!(
        feedback["reviewPolicy"]["examples"], 2,
        "A human vote and feedback are not two examples"
    );
    sign_out().await;
}

#[tokio::test]
async fn a_human_choice_on_another_brief_during_the_grace_period_vetoes_sending() {
    let _home = TestHome::new("review-last-veto");
    let c = Case::new("auto", "delegate").await;
    c.verdict(1.);
    c.tick().await.unwrap();
    assert_eq!(c.view()["briefReviews"][0]["status"], "queued");
    c.db()
        .execute(
            "INSERT INTO council_review_habits VALUES(?1,'s',zeroblob(32),'length','detailed',?2)",
            rusqlite::params![c.pid, now()],
        )
        .unwrap();
    c.due();
    c.tick().await.unwrap();
    assert_eq!(c.mock.requests_of("prompt").len(), 1);
    assert_eq!(c.view()["briefReviews"][0]["status"], "stopped");
    sign_out().await;
}

const LOCAL_FORMAT:&str="```futureos-choice\ntitle: Which format should I use for the local draft?\ncontext: Only the file format changes. The draft stays local.\nmode: single\noption: markdown | Markdown\noption: plain-text | Plain text\n```";
const ORDER:&str="```futureos-choice\ntitle: 先写测试还是先写实现代码？\ncontext: 只调整顺序，测试和实现代码都要写。\nmode: single\noption: tests-first | 先写测试\noption: implementation-first | 先写实现代码\n```";
impl Case {
    fn execution(&self, confidence: f64) {
        self.server.push(PATH,200,json!({"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":json!({"choice":0,"confidence":confidence,"category":"implementation","reason":"This is reversible and meets the criteria."}).to_string()}}]}));
    }
    async fn run_work(&self, option: &str, phrase: &str) {
        let (entered, wait) = oneshot::channel();
        let (answer, data) = oneshot::channel();
        self.mock.push("prompt", Reply::Deferred { entered, data });
        let (result, ()) = tokio::join!(self.tick(), async {
            tokio::time::timeout(Duration::from_secs(5), wait)
                .await
                .expect("no execution prompt")
                .unwrap();
            let cmd = self.mock.requests_of("prompt").pop().unwrap();
            assert_eq!(cmd.busy_policy, future_agent::rpc::council::ANSWER_V2);
            assert!(cmd.message.contains(phrase));
            assert!(!cmd.message.contains("reversible and meets"));
            assert_eq!(cmd.choice.unwrap().selected_ids, [option]);
            answer
                .send(
                    json!({"run_id":cmd.requested_run_id,"accepted_state":"running","run_epoch":2}),
                )
                .unwrap();
        });
        result.unwrap();
    }
}

#[tokio::test]
async fn strong_model_choice_resumes_same_assignment_without_a_human_and_without_a_loop() {
    let _home = TestHome::new("review-execute");
    let c = Case::new("execute", "delegate").await;
    assert!(c.mock.requests_of("prompt")[0].message.contains(ORDER));
    c.offer(ORDER);
    c.execution(0.99);
    c.tick().await.unwrap();
    let view = c.view();
    assert_eq!(view["reviewPolicy"]["mode"], "execute");
    assert_eq!(view["briefReviews"][0]["execute"], true);
    assert_eq!(view["briefReviews"][0]["status"], "queued", "{view}");
    assert_eq!(c.mock.requests_of("prompt").len(), 1);
    c.due();
    c.run_work("tests-first", "请直接继续原委托").await;
    assert_eq!(c.view()["briefReviews"][0]["status"], "sent");
    let db = c.db();
    let (session,run,accept,limited):(String,String,String,bool)=db.query_row("SELECT b.session,b.run,e.acceptance,t.read_only FROM council_bound_runs b JOIN council_entries e ON b.work=e.id JOIN council_turn_limits t ON t.request=b.request WHERE e.source_id IS NOT NULL",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
    assert_eq!(session, "s");
    assert_ne!(run, c.run);
    assert!(!limited);
    assert_eq!(accept, "Preserve order");
    c.mock.default_data("get_session_entries",json!({"total":1,"nextOffset":1,"entries":[{"id":"followup","kind":"assistant","role":"assistant","runId":run,"run":{"status":"completed"},"createdAtMs":124,"blocks":[{"kind":"text","text":ORDER}]}]}));
    c.tick().await.unwrap();
    assert_eq!(c.server.requests().len(), 2);
    assert_eq!(c.mock.requests_of("prompt").len(), 2);
    sign_out().await;
}

const NATURAL: &str = "```futureos-choice\ntitle: What should I start with for the local prototype?\ncontext: Both steps are required and only the order changes.\nmode: single\noption: checks | Add tests first\noption: code | Write the implementation first\n```";

#[tokio::test]
async fn global_draft_scores_a_natural_implementation_choice_only_after_manual_acceptance() {
    let _home = TestHome::new("review-global-shadow");
    let c = Case::start("draft", "delegate", "Preserve order", true, false).await;
    c.offer(NATURAL);
    c.server.push(PATH,200,json!({"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":json!({"choice":0,"confidence":1.0,"category":"advice","reason":"Tests help catch regressions early."}).to_string()}}]}));
    c.tick().await.unwrap();
    c.due();
    c.tick().await.unwrap();
    let view = c.view();
    let review = &view["briefReviews"][0];
    assert_eq!(review["status"], "draft", "{view}");
    assert_eq!(review["selectedId"], "checks");
    assert_eq!(review["projectId"], c.pid);
    assert_eq!(
        view["reviewPolicy"]["shadow"],
        json!({"compared":0,"agreed":0})
    );
    assert_eq!(c.mock.requests_of("prompt").len(), 1);
    let requests = c.server.requests();
    assert_eq!(requests.len(), 2);
    assert!(!requests[1].2.contains("Compare search options"));
    assert!(!requests[1].2.contains("Preserve order"));
    let answer = json!({"op":"answer","requestId":"manual","sessionId":"s","questionId":review["questionId"],"text":"","selectedIds":["checks"]});
    accept(&c.mock, &c.scope, answer.clone()).await;
    let replay = send(&c.scope, answer).await.unwrap();
    assert_eq!(
        replay["reviewPolicy"]["shadow"],
        json!({"compared":1,"agreed":1})
    );
    assert_eq!(replay["reviewPolicy"]["examples"], 0);
    assert_eq!(c.mock.requests_of("prompt").len(), 2);
    let off = send(&c.scope, json!({"op":"setReviewPolicy","requestId":"off","revision":2,"mode":"off","global":true,"projectId":"","dailyLimit":3})).await.unwrap();
    assert_eq!(
        off["reviewPolicy"]["shadow"],
        json!({"compared":0,"agreed":0})
    );
    sign_out().await;
}

#[tokio::test]
async fn global_execution_skips_noncanonical_cards_isolates_votes_and_stops_on_bad_feedback() {
    let _home = TestHome::new("review-global-execute");
    let c = Case::start("execute", "delegate", "Preserve order", true, true).await;
    let db = c.db();
    db.execute_batch(
        "INSERT INTO council_projects VALUES('other',1,'Second','','','','delegate',0);
        INSERT INTO council_memberships VALUES('other-session','other');",
    )
    .unwrap();
    db.execute("INSERT INTO council_review_habits VALUES('other','other-session',zeroblob(32),'order','implementation-first',?)",[now()]).unwrap();
    for text in [NATURAL, &format!("Publish first.\n{ORDER}")] {
        c.offer(text);
        c.tick().await.unwrap();
        assert_eq!(c.view()["reviewPolicy"]["today"], 0);
        assert_eq!(c.view()["briefReviews"], json!([]));
        assert_eq!(c.server.requests().len(), 1);
    }
    c.offer(ORDER);
    c.execution(1.0);
    c.tick().await.unwrap();
    let view = c.view();
    assert_eq!(view["briefReviews"][0]["status"], "queued", "{view}");
    assert_eq!(view["reviewPolicy"]["examples"], 1);
    assert_eq!(view["reviewPolicy"]["today"], 1);
    let requests = c.server.requests();
    assert_eq!(requests.len(), 2);
    let body: Value = serde_json::from_str(&requests[1].2).unwrap();
    let evidence: Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(evidence["preferences"], json!({}));
    assert_eq!(evidence["accept"], "Preserve order");
    c.due();
    c.run_work("tests-first", "请直接继续原委托").await;
    let feedback = json!({"op":"reviewFeedback","requestId":"bad","id":view["briefReviews"][0]["id"],"feedback":"bad"});
    let after = send(&c.scope, feedback).await.unwrap();
    assert_eq!(after["reviewPolicy"]["mode"], "draft");
    assert_eq!(after["reviewPolicy"]["revision"], 3);
    assert_eq!(after["reviewPolicy"]["global"], true);
    assert_eq!(
        after["reviewPolicy"]["shadow"],
        json!({"compared":0,"agreed":0})
    );
    assert!(!reviewer::guidance(&db, "other").unwrap().contains(ORDER));
    assert!(reviewer::guidance(&db, "other").unwrap().contains(SHORT));
    sign_out().await;
}

#[tokio::test]
async fn ineligible_assignment_never_reserves_execution_quota() {
    let _home = TestHome::new("review-risky-contract");
    let c = Case::with_acceptance("execute", "delegate", "Publish the result").await;
    c.offer(ORDER);
    c.tick().await.unwrap();
    assert_eq!(c.view()["reviewPolicy"]["today"], 0);
    assert_eq!(c.view()["briefReviews"], json!([]));
    assert_eq!(c.server.requests().len(), 1);
    sign_out().await;
}

#[tokio::test]
async fn another_workspace_cannot_inherit_an_automatic_execution_grant() {
    let _home = TestHome::new("review-moved");
    let c = Case::new("execute", "delegate").await;
    // Move before the question appears: a perfectly current question stamp
    // still cannot transfer a grant from the original assignment's cwd.
    let mut state = idle();
    state["cwd"] = "/other".into();
    c.mock.default_data("get_state", state);
    c.offer(LOCAL_FORMAT);
    c.execution(1.0);
    c.tick().await.unwrap();
    c.due();
    c.tick().await.unwrap();
    assert_eq!(c.mock.requests_of("prompt").len(), 1);
    assert_eq!(c.view()["briefReviews"][0]["status"], "stopped");
    sign_out().await;
}

#[tokio::test]
async fn execution_must_be_opted_into_separately_even_on_a_canonical_question() {
    let _home = TestHome::new("review-display");
    let c = Case::new("auto", "delegate").await;
    c.offer(ORDER);
    c.execution(1.);
    c.tick().await.unwrap();
    c.due();
    c.tick().await.unwrap();
    assert_eq!(c.mock.requests_of("prompt").len(), 1);
    assert_ne!(c.view()["briefReviews"][0]["status"], "sent");
    assert!(!c.mock.requests_of("prompt")[0].message.contains(ORDER));
    sign_out().await;
}

#[tokio::test]
async fn execution_without_explicit_criteria_never_even_contacts_the_reviewer() {
    let _home = TestHome::new("review-no-criteria");
    let c = Case::with_acceptance("execute", "delegate", "").await;
    c.offer(ORDER);
    c.tick().await.unwrap();
    assert_eq!(c.view()["briefReviews"], json!([]));
    assert_eq!(c.server.requests().len(), 1);
    sign_out().await;
}
#[tokio::test]
async fn executive_mode_cannot_replace_the_users_role_in_an_undelegated_stage() {
    let _home = TestHome::new("review-no-delegation");
    let c = Case::new("execute", "decisions").await;
    c.offer(ORDER);
    c.tick().await.unwrap();
    assert_eq!(c.server.requests().len(), 1);
    sign_out().await;
}

impl Case {
    async fn takeover_request(&self) -> Value {
        let view = send(&self.scope, json!({"op":"snapshot"})).await.unwrap();
        let work = view["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["kind"] == "work" && v["runId"] == self.run)
            .unwrap();
        json!({"op":"controlWork","action":"lead","id":work["id"],"requestId":"take-over","revision":work["revision"],"version":work["control"]["version"],"sessionId":"s","projectId":self.pid,"runId":self.run})
    }
}
#[tokio::test]
async fn work_takeover_before_automatic_claim_is_permanent_for_that_ticket() {
    let _home = TestHome::new("takeover-first");
    let c = Case::new("auto", "delegate").await;
    c.verdict(1.0);
    c.tick().await.unwrap();
    c.due();
    let mut req = c.takeover_request().await;
    let view = send(&c.scope, req.clone()).await.unwrap();
    assert_eq!(view["briefReviews"][0]["status"], "stopped");
    assert_eq!(view["receipt"]["status"], "saved");
    req["version"] = (req["version"].as_i64().unwrap() + 1).into();
    req["action"] = "delegate".into();
    req["requestId"] = "return".into();
    send(&c.scope, req).await.unwrap();
    c.tick().await.unwrap();
    assert_eq!(c.mock.requests_of("prompt").len(), 1);
    assert_eq!(c.view()["briefReviews"][0]["status"], "stopped");
}
#[tokio::test]
async fn work_takeover_after_final_claim_does_not_pretend_to_cancel_the_reply() {
    let _home = TestHome::new("claim-first");
    let c = Case::new("auto", "delegate").await;
    c.verdict(1.0);
    c.tick().await.unwrap();
    let req = c.takeover_request().await;
    c.due();
    let (entered, wait) = oneshot::channel();
    let (answer, data) = oneshot::channel();
    c.mock.push("prompt", Reply::Deferred { entered, data });
    let (result, ()) = tokio::join!(c.tick(), async {
        tokio::time::timeout(Duration::from_secs(10), wait)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(c.view()["briefReviews"][0]["status"], "unknown");
        assert_eq!(send(&c.scope, req).await.unwrap_err(), CONFLICT);
        let cmd = c.mock.requests_of("prompt").pop().unwrap();
        answer
            .send(json!({"run_id":cmd.requested_run_id,"accepted_state":"running","run_epoch":3}))
            .unwrap();
    });
    result.unwrap();
    let view = c.view();
    assert_eq!(view["briefReviews"][0]["status"], "sent");
    assert!(view["briefReviews"][0]["nextWorkId"].is_string());
    assert_eq!(c.mock.requests_of("prompt").len(), 2);
}

#[tokio::test]
async fn optional_semantic_advice_compares_real_choices_but_never_acts_on_a_rephrasing() {
    let _home = TestHome::new("review-advice");
    let c = Case::new("auto", "delegate").await;
    c.db()
        .execute(
            "INSERT INTO council_review_semantic SELECT revision FROM council_review_policy",
            [],
        )
        .unwrap();
    c.offer(&SHORT.replace("报告要写多详细？", "摘要里保留多少细节？"));
    c.server.push(PATH,200,json!({"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":json!({"choice":1,"confidence":1.0,"category":"length","risk":"routine","reason":"更多细节便于对照。"}).to_string()}}]}));
    c.tick().await.unwrap();
    let item = c.view()["briefReviews"][0].clone();
    assert_eq!(item["status"], "draft", "{item}");
    assert!(item["basis"].as_str().unwrap().contains("由你决定"));
    assert!(!c
        .server
        .requests()
        .last()
        .unwrap()
        .2
        .contains("Compare search options"));
    let change = |action: &str| json!({"op":"reviewPreference","id":item["id"],"action":action,"requestId":action});
    assert_eq!(send(&c.scope, change("reset")).await.unwrap_err(), CONFLICT);
    let saved = send(&c.scope, change("ask")).await.unwrap();
    assert_eq!(saved["briefReviews"][0]["preference"], "ask");
    let mut reset = change("reset");
    reset["requestId"] = "undo".into();
    send(&c.scope, reset).await.unwrap();
    c.tick().await.unwrap();
    assert_eq!(c.mock.requests_of("prompt").len(), 1);
    let answer = json!({"op":"answer","sessionId":"s","questionId":item["questionId"],"text":"","selectedIds":["short"],"requestId":"manual"});
    let decided = accept(&c.mock, &c.scope, answer).await;
    assert_eq!(decided["briefReviews"][0]["shadow"], "different");
    assert_eq!(decided["reviewPolicy"]["examples"], 0);
}

#[tokio::test]
async fn bundled_reviewer_recovers_before_spending_without_reenrolling_work() {
    let _home = TestHome::new("review-bundle-recovery");
    let c = Case::new("bundled", "delegate").await;
    c.offer(ORDER);
    // Simulate a pre-marker grant with a now-retired host-picked model.
    c.db()
        .execute_batch(
            "DELETE FROM council_review_managed;
        UPDATE council_review_policy SET model='future/gpt-6.3-astra';",
        )
        .unwrap();
    c.mock.default_data(
        "list_models",
        json!({"models":[],"defaultModel":"future/test","isScoped":false}),
    );
    c.tick().await.unwrap();
    assert_eq!(c.view()["reviewPolicy"]["today"], 0);
    assert_eq!(c.server.requests().len(), 1);
    let models = ["decider", "image-generator", "deepseek-flash"].map(|id| {
        json!({
            "provider":"future", "id":id, "label":"Example", "supportsImages":false,
            "thinkingLevel":"default", "contextWindow":1000, "isDefault":false, "recommended":false
        })
    });
    c.mock.default_data(
        "list_models",
        json!({"models":models,"defaultModel":"future/decider","isScoped":false}),
    );
    let unavailable = send(&c.scope, json!({"op":"snapshot"})).await.unwrap();
    assert_eq!(unavailable["reviewPolicy"]["model"], "");
    c.tick().await.unwrap();
    assert_eq!(c.view()["reviewPolicy"]["today"], 0);
    c.mock.default_data(
        "list_models",
        json!({"models":models,"defaultModel":"future/deepseek-flash","isScoped":false}),
    );
    let view = send(&c.scope, json!({"op":"snapshot"})).await.unwrap();
    assert_eq!(view["reviewPolicy"]["model"], "future/deepseek-flash");
    c.execution(0.99);
    c.tick().await.unwrap();
    let view = c.view();
    assert_eq!(view["reviewPolicy"]["revision"], 2);
    assert_eq!(view["reviewPolicy"]["today"], 1);
    assert_eq!(view["briefReviews"][0]["status"], "queued");
    assert_eq!(view["briefReviews"][0]["model"], "future/deepseek-flash");
    assert_eq!(c.server.requests().len(), 2);
    assert!(c.server.requests()[1].2.contains("deepseek-flash"));
    sign_out().await;
}
