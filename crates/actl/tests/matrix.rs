//! The client against the mock: each kind of turn, for each protocol, version,
//! transport and binding.

use std::path::PathBuf;
use std::time::Duration;

use actl::registry::PROTOCOLS;
use actl_core::server::MockServer;
use actl_core::{
    Agent, AnswerPolicy, ClientOptions, Error, Event, MockOptions, Outcome, PermissionMode,
    Protocol, Target, ToolStatus, Trace, Transport, TurnReport, run_turn,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;

const TIMEOUT: Duration = Duration::from_secs(60);

/// One way to reach the mock.
#[derive(Clone, Copy)]
struct Way {
    protocol: &'static dyn Protocol,
    version: &'static str,
    transport: Transport,
    binding: Option<&'static str>,
}

impl std::fmt::Display for Way {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let binding = self.binding.unwrap_or_default();
        write!(f, "{} {} {:?} {binding}", self.protocol.id(), self.version, self.transport)
    }
}

fn ways() -> Vec<Way> {
    let mut ways = Vec::new();
    for protocol in PROTOCOLS.iter().copied() {
        let bindings: &[Option<&str>] =
            if protocol.id() == "a2a" { &[Some("jsonrpc"), Some("rest")] } else { &[None] };
        for version in protocol.versions() {
            for (transport, _) in version.transports {
                for binding in bindings {
                    let (version, transport) = (version.id, *transport);
                    ways.push(Way { protocol, version, transport, binding: *binding });
                }
            }
        }
    }
    ways
}

struct Session {
    agent: Box<dyn Agent>,
    /// The mock lives as long as the session.
    _server: Option<MockServer>,
    target: Target,
    options: ClientOptions,
    way: Way,
}

async fn open(way: Way) -> Session {
    let (server, target) = if way.transport == Transport::Stdio {
        let args = ["mock", way.protocol.id(), "--stdio"].map(str::to_owned).to_vec();
        (None, Target::command(env!("CARGO_BIN_EXE_actl"), args))
    } else {
        let options = MockOptions::default();
        let server = MockServer::start(way.protocol, options, "127.0.0.1:0").await.unwrap();
        let target = Target::url(server.url(way.transport));
        (Some(server), target)
    };
    let options = ClientOptions {
        version: Some(way.version.to_owned()),
        binding: way.binding.map(str::to_owned),
        cwd: PathBuf::from("."),
        ..ClientOptions::default()
    };
    let agent = connect(way, &target, &options, None).await;
    Session { agent, _server: server, target, options, way }
}

async fn connect(
    way: Way,
    target: &Target,
    options: &ClientOptions,
    session: Option<&str>,
) -> Box<dyn Agent> {
    let agent = way.protocol.connect(target, options, Trace::default()).await;
    let mut agent = agent.unwrap_or_else(|e| panic!("{way}: {e:?}"));
    agent.open(session).await.unwrap_or_else(|e| panic!("{way}: {e:?}"));
    agent
}

impl Session {
    async fn turn(&mut self, prompt: &str) -> TurnReport {
        let (report, error) = self.try_turn(prompt, TIMEOUT, |_| false).await;
        assert!(error.is_none(), "{} {prompt}: {error:?}", self.way);
        report
    }

    /// Runs a turn and cancels it at the first event that `stop` accepts.
    async fn try_turn(
        &mut self,
        prompt: &str,
        timeout: Duration,
        stop: fn(&Event) -> bool,
    ) -> (TurnReport, Option<Error>) {
        let answers = AnswerPolicy::new(PermissionMode::Allow);
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let mut watch = |event: &Event| {
            if stop(event) {
                token.cancel();
            }
        };
        let agent = &mut *self.agent;
        let (report, result) = run_turn(agent, prompt, &answers, cancel, timeout, &mut watch).await;
        (report, result.err())
    }
}

/// Runs `test` on each way at the same time, and names the ones that fail.
async fn on_each_way<F>(test: impl Fn(Way) -> F)
where
    F: Future<Output = ()> + Send + 'static,
{
    let mut runs = tokio::task::JoinSet::new();
    for way in ways() {
        runs.spawn(test(way));
    }
    runs.join_all().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn turns_give_the_same_words_everywhere() {
    on_each_way(async |way| {
        let mut session = open(way).await;
        let id = way.protocol.id();

        let report = session.turn("hello there").await;
        assert_eq!(report.text, "Echo: hello there", "{way}");
        assert_eq!(report.outcome, Some(Outcome::Completed), "{way}");

        let report = session.turn("think").await;
        assert_eq!(report.text, "Then I answer.", "{way}");
        // A2A has no thoughts and no tool calls.
        if id != "a2a" {
            assert_eq!(report.thought, "First I think.", "{way}");
            let report = session.turn("tool").await;
            let tool = &report.tools[0];
            assert_eq!(tool.name.as_deref(), Some("search"), "{way}");
            assert_eq!(tool.status, ToolStatus::Done, "{way}");
            assert_eq!(tool.input, Some(json!({ "query": "actl" })), "{way}");
            assert_eq!(tool.output, Some(json!("3 results")), "{way}");
            let report = session.turn("broken").await;
            // Before version 1.1, AG-UI cannot say that a call failed.
            let can_fail = id == "acp" || way.version == "1.1";
            let expected = if can_fail { ToolStatus::Failed } else { ToolStatus::Done };
            assert_eq!(report.tools[0].status, expected, "{way}");
            let why = can_fail.then_some("the index is offline");
            assert_eq!(report.tools[0].error.as_deref(), why, "{way}");
        }
        if id != "agui" {
            let report = session.turn("artifact").await;
            assert_eq!(report.artifacts[0].name.as_deref(), Some("report.md"), "{way}");
            assert_eq!(report.artifacts[0].text, "# Report", "{way}");
            assert_eq!(report.text, "The report is ready.", "{way}");
        }
        if id == "agui" {
            let report = session.turn("state").await;
            assert_eq!(report.state, Some(json!({ "count": 2 })), "{way}");
        }
        session.agent.close().await.unwrap();
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_gets_its_answer() {
    on_each_way(async |way| {
        let mut session = open(way).await;
        let report = session.turn("ask").await;
        let is_legacy = way.protocol.id() == "agui" && way.version == "0.x";
        if way.protocol.id() == "acp" {
            // The question waits inside the turn.
            assert_eq!(report.questions[0].answer.as_deref(), Some("yes"), "{way}");
            assert_eq!(report.text, "You chose yes.", "{way}");
            return;
        }
        if is_legacy {
            assert_eq!(report.text, "Delete the file?", "{way}");
        } else {
            assert_eq!(report.outcome, Some(Outcome::NeedsInput), "{way}");
            assert!(report.questions[0].text.contains("Delete the file?"), "{way}");
        }
        let report = session.turn("yes").await;
        assert_eq!(report.text, "You chose yes.", "{way}");
        assert_eq!(report.outcome, Some(Outcome::Completed), "{way}");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failure_is_the_end_of_the_turn_and_not_of_the_session() {
    on_each_way(async |way| {
        let mut session = open(way).await;
        let report = session.turn("fail").await;
        assert_eq!(report.outcome, Some(Outcome::Failed), "{way}");
        assert_eq!(report.text, "I try.", "{way}");
        assert!(report.detail.unwrap().contains("the model is not available"), "{way}");
        assert_eq!(session.turn("again").await.text, "Echo: again", "{way}");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_ends_the_turn_and_not_the_session() {
    on_each_way(async |way| {
        let mut session = open(way).await;
        let is_text: fn(&Event) -> bool = |event| matches!(event, Event::Text { .. });
        let (report, error) = session.try_turn("wait", TIMEOUT, is_text).await;
        assert!(error.is_none(), "{way}: {error:?}");
        assert_eq!(report.outcome, Some(Outcome::Cancelled), "{way}");
        assert_eq!(session.turn("again").await.text, "Echo: again", "{way}");
    })
    .await;
}

/// The mock waits for ever, so the limit always ends this turn. Its length does
/// not change the result.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_with_no_end_reaches_the_limit() {
    on_each_way(async |way| {
        let mut session = open(way).await;
        let limit = Duration::from_millis(300);
        let (_, error) = session.try_turn("wait", limit, |_| false).await;
        assert_eq!(error.map(|e| e.code), Some("timeout"), "{way}");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_connection_is_an_error_and_no_end() {
    on_each_way(async |way| {
        let mut session = open(way).await;
        let (report, error) = session.try_turn("drop", TIMEOUT, |_| false).await;
        let error = error.unwrap_or_else(|| panic!("{way}: no error"));
        assert_eq!(error.kind, actl_core::Kind::Transport, "{way}: {error:?}");
        assert_eq!(report.outcome, None, "{way}");
    })
    .await;
}

/// A new connection continues the session, so the agent still knows its open
/// question.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_connection_continues_the_session() {
    on_each_way(async |way| {
        // A new process of the mock has no old sessions.
        if way.transport == Transport::Stdio {
            return;
        }
        let mut session = open(way).await;
        session.turn("input").await;
        let id = session.agent.session().unwrap_or_else(|| panic!("{way}: no session"));
        session.agent.close().await.unwrap();
        session.agent = connect(way, &session.target, &session.options, Some(&id)).await;
        let report = session.turn("blue").await;
        assert_eq!(report.text, "You said blue.", "{way}");
    })
    .await;
}
