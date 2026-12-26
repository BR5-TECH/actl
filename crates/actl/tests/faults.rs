//! Proves each conformance check: all of them pass on the clean mock, and each
//! fault of the mock is found by exactly the checks that name it.

use std::path::PathBuf;
use std::time::Duration;

use actl::registry::PROTOCOLS;
use actl_core::check::{Selection, run_checks};
use actl_core::protocol::select_version;
use actl_core::server::MockServer;
use actl_core::{
    CheckContext, CheckResult, ClientOptions, MockOptions, Protocol, Secret, Status, Target,
    Transport,
};

/// Only a check of a missing answer waits this long.
const TIMEOUT: Duration = Duration::from_secs(20);

/// Runs all checks against a mock with this fault.
async fn check(
    protocol: &'static dyn Protocol,
    version: &'static str,
    transport: Transport,
    binding: Option<&str>,
    fault: Option<&'static str>,
) -> Vec<CheckResult> {
    let mut server = None;
    let target = if transport == Transport::Stdio {
        let mut args = vec!["mock".to_owned(), protocol.id().to_owned(), "--stdio".to_owned()];
        args.extend(fault.into_iter().flat_map(|f| ["--fault".to_owned(), f.to_owned()]));
        Target::command(env!("CARGO_BIN_EXE_actl"), args)
    } else {
        let bearer = Some(Secret::new("token"));
        let options = MockOptions { fault, bearer, ..MockOptions::default() };
        let mock = MockServer::start(protocol, options, "127.0.0.1:0").await.unwrap();
        let url = mock.url(transport);
        server = Some(mock);
        Target::url(url).with_bearer("token")
    };
    let options = ClientOptions {
        version: Some(version.to_owned()),
        binding: binding.map(str::to_owned),
        cwd: PathBuf::from("."),
        ..ClientOptions::default()
    };
    let info = select_version(protocol, Some(version), transport).unwrap();
    let context =
        CheckContext::new(protocol, &target, &options, info, "hello", TIMEOUT, true).unwrap();
    let results = run_checks(&context, &Selection::default(), |_| {}).await;
    drop(server);
    results.unwrap_or_else(|e| panic!("{} {version} {fault:?}: {e:?}", protocol.id()))
}

fn bindings(protocol: &dyn Protocol) -> &'static [Option<&'static str>] {
    if protocol.id() == "a2a" { &[Some("jsonrpc"), Some("rest")] } else { &[None] }
}

fn failed(results: &[CheckResult]) -> Vec<&'static str> {
    let mut ids: Vec<_> =
        results.iter().filter(|r| r.status == Status::Fail).map(|r| r.id).collect();
    ids.sort_unstable();
    ids
}

#[tokio::test(flavor = "multi_thread")]
async fn the_clean_mock_passes_each_check() {
    for protocol in PROTOCOLS {
        for version in protocol.versions() {
            for (transport, _) in version.transports {
                for binding in bindings(*protocol) {
                    let results = check(*protocol, version.id, *transport, *binding, None).await;
                    let bad: Vec<_> = results.iter().filter(|r| r.status == Status::Fail).collect();
                    let place = format!("{} {} {transport:?}", protocol.id(), version.id);
                    assert!(bad.is_empty(), "{place} {binding:?}: {bad:#?}");
                }
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn each_fault_is_found_by_its_checks_alone() {
    let mut runs = tokio::task::JoinSet::new();
    for protocol in PROTOCOLS {
        for fault in protocol.faults() {
            for version in protocol.versions().iter().filter(|v| fault.versions.contains(&v.id)) {
                let transports = version.transports.iter().map(|(t, _)| *t);
                for transport in transports
                    .filter(|t| fault.transports.is_empty() || fault.transports.contains(t))
                {
                    for binding in bindings(*protocol) {
                        runs.spawn(async move {
                            let id = Some(fault.id);
                            let results =
                                check(*protocol, version.id, transport, *binding, id).await;
                            // A rule of one binding has no meaning on the other one.
                            let is_skipped = |id: &&str| {
                                results.iter().any(|r| r.id == *id && r.status == Status::Skip)
                            };
                            let mut expected: Vec<_> =
                                fault.fails.iter().copied().filter(|id| !is_skipped(id)).collect();
                            expected.sort_unstable();
                            if expected.is_empty() && *binding != Some("rest") {
                                return Some(format!("{}: its checks are skipped", fault.id));
                            }
                            let found = failed(&results);
                            let place = format!(
                                "{} {} {transport:?} {binding:?} {}",
                                protocol.id(),
                                version.id,
                                fault.id
                            );
                            (found != expected).then(|| {
                                let why: Vec<_> =
                                    results.iter().filter_map(|r| r.why.as_ref()).collect();
                                format!("{place}: found {found:?}, expected {expected:?} {why:?}")
                            })
                        });
                    }
                }
            }
        }
    }
    let problems: Vec<String> = runs.join_all().await.into_iter().flatten().collect();
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn each_check_has_a_fault_on_each_of_its_versions() {
    for protocol in PROTOCOLS {
        let checks = protocol.checks();
        for fault in protocol.faults() {
            for id in fault.fails {
                assert!(checks.iter().any(|c| c.id == *id), "{} names {id}", fault.id);
            }
        }
        for check in checks {
            for version in check.versions {
                let proved = protocol
                    .faults()
                    .iter()
                    .any(|f| f.fails.contains(&check.id) && f.versions.contains(version));
                assert!(proved, "no fault proves {} on version {version}", check.id);
            }
        }
    }
}
