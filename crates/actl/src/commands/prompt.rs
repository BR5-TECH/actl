use std::io::Read;

use actl_core::{Error, Event, Result, TurnReport, run_turn};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::{connect, limit};
use crate::args::{Format, PromptArgs};
use crate::output::{self, TextView};
use crate::setup;

pub async fn run(args: PromptArgs) -> Result<u8> {
    let (mut setup, words) = setup::from_words(&args.words, &args.agent, &args.command)?;
    if words.is_empty() {
        return Err(Error::usage("no_prompt", "the prompt is not given")
            .hint("Give it in quotes after the protocol. `-` reads it from stdin."));
    }
    let prompts = words.iter().map(|w| read_prompt(w)).collect::<Result<Vec<_>>>()?;
    if args.session.is_some() {
        setup.session = args.session;
    }
    let trace = setup::trace(&args.agent, &setup.target, args.format)?;
    let mut agent = connect(&setup, trace).await?;
    limit(setup.timeout, agent.open(setup.session.as_deref())).await?;
    let mut view = TextView::new(args.format);
    let label = format!("{} {}", setup.protocol.title(), agent.version());
    let mut shown = None;
    if args.format == Format::Text {
        shown = agent.session();
        let id = shown.as_deref().map(|id| format!(" session {id}")).unwrap_or_default();
        view.note(&format!("[{label}]{id}"));
    }

    let answers = setup.answers();
    answers.prepare(args.answer);
    let interrupt = CancellationToken::new();
    listen_for_interrupt(interrupt.clone());
    let mut turns: Vec<TurnReport> = Vec::new();
    let mut failure = None;
    for prompt in &prompts {
        let mut show = |event: &Event| match args.format {
            Format::Text | Format::Quiet => view.show(event),
            Format::Json | Format::Wire => {}
        };
        let (report, result) = run_turn(
            &mut *agent,
            prompt,
            &answers,
            interrupt.child_token(),
            setup.timeout,
            &mut show,
        )
        .await;
        view.end_line();
        let ended_well = output::turn_code(&report) == 0;
        turns.push(report);
        failure = result.err();
        if failure.is_some() || !ended_well || interrupt.is_cancelled() {
            break;
        }
    }
    let version = agent.version().to_owned();
    let session = agent.session();
    if args.format == Format::Text
        && session != shown
        && let Some(id) = &session
    {
        view.note(&format!("[session] {id}"));
    }
    let _ = limit(setup.timeout, agent.close()).await;

    let code = match (&failure, turns.last()) {
        _ if interrupt.is_cancelled() => output::INTERRUPTED,
        (Some(error), _) => output::exit_code(error),
        (None, _) if answers.all_denied() => output::DENIED,
        (None, Some(last)) => output::turn_code(last),
        (None, None) => 0,
    };
    if args.format == Format::Json {
        output::json(json!({
            "protocol": setup.protocol.id(),
            "version": version,
            "session": session,
            "turns": turns,
            "error": failure,
        }));
    } else if let Some(error) = &failure {
        output::error(error, args.format);
    } else if args.format != Format::Text
        && code == output::FAILED
        && let Some(last) = turns.last()
    {
        // The quiet and wire formats show no end, so the reason goes to stderr.
        let detail = last.detail.as_deref().unwrap_or("no reason");
        eprintln!("the turn did not complete: {detail}");
    }
    let unused = answers.take_unused();
    if !unused.is_empty() {
        eprintln!("warning: no question used the answers {unused:?}");
    }
    Ok(code)
}

fn read_prompt(word: &str) -> Result<String> {
    if word != "-" {
        return Ok(word.to_owned());
    }
    let mut text = String::new();
    std::io::stdin()
        .read_to_string(&mut text)
        .map_err(|e| Error::usage("bad_stdin", format!("cannot read the prompt: {e}")))?;
    Ok(text)
}

/// The first interrupt cancels the turn. The second one ends the program.
fn listen_for_interrupt(token: CancellationToken) {
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            token.cancel();
        }
        if tokio::signal::ctrl_c().await.is_ok() {
            std::process::exit(output::INTERRUPTED.into());
        }
    });
}
