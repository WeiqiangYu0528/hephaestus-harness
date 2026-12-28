//! Opt-in team experiment. Default execution is offline and uses a script.
use hephaestus_server::team::{Mode, Phase, Reply, Routing, Send, Team};
use serde_json::json;

const USAGE: &str = "cargo run --locked -p hephaestus-server --example team -- <centralized|swarm|hybrid> [--seed NUMBER] [--turns NUMBER] [--ollama MODEL 'goal']";

// A scripted case so all three topologies can be inspected without a provider.
fn scripted(input: &hephaestus_server::team::Activation) -> Reply {
    let mut send = Vec::new();
    let report = match (input.phase, input.member.as_str()) {
        (Phase::Plan, _) => "Analyst, inspect interval boundaries. Reviewer, propose tests.",
        (Phase::Work, "analyst") => {
            if !input.recipients.is_empty() {
                send.push(Send {
                    to: "reviewer".into(),
                    text: "Check both touching boundaries.".into(),
                });
            }
            "Use half-open intervals. Strict inequalities allow adjacent bookings."
        }
        (Phase::Work, "reviewer") => {
            if !input.recipients.is_empty() {
                send.push(Send {
                    to: "analyst".into(),
                    text: "Would a one-minute overlap still be rejected?".into(),
                });
            }
            "Test adjacency in both directions, plus a one-minute overlap."
        }
        (Phase::Review, "analyst") => "Yes. A positive overlap satisfies both strict inequalities.",
        (Phase::Review, _) => "Both touching boundaries must pass. A genuine overlap must fail.",
        (Phase::Synthesize, _) => {
            "Use half-open intervals and test both boundaries and a real overlap."
        }
        _ => unreachable!("the demo has a fixed roster"),
    };
    Reply {
        report: report.into(),
        send,
    }
}

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let mode = match args.next().as_deref() {
        Some("centralized") => Mode::Centralized,
        Some("swarm") => Mode::Swarm,
        Some("hybrid") => Mode::Hybrid,
        Some("--help") => {
            println!("{USAGE}");
            return Ok(());
        }
        _ => return Err(USAGE.into()),
    };
    let mut team = Team {
        mode,
        routing: Routing::RoundRobin,
        workers: vec!["analyst".into(), "reviewer".into()],
        // Enough for planning, two workers, two rounds of feedback and synthesis.
        max_turns: 8,
    };
    let mut live = None;
    while let Some(option) = args.next() {
        let value = args.next().ok_or(USAGE)?;
        match option.as_str() {
            "--seed" => team.routing = Routing::Random(value.parse().map_err(|_| USAGE)?),
            "--turns" => team.max_turns = value.parse().map_err(|_| USAGE)?,
            "--ollama" if live.is_none() => live = Some((value, args.next().ok_or(USAGE)?)),
            _ => return Err(USAGE.into()),
        }
    }
    let outcome = if let Some((model, goal)) = live {
        let cfg = serde_json::from_value(json!({"provider": {
            "dialect":"openai", "base_url":hephaestus_core::OLLAMA_BASE_URL,
            "api_key":"ollama", "model":model
        }}))
        .map_err(|e| e.to_string())?;
        let run = team.run_model(&cfg, &goal)?;
        eprintln!(
            "{} separate Hephaestus logs, one model slot.",
            run.sessions.len()
        );
        run.outcome
    } else {
        eprintln!("Offline scripted example. No model calls.");
        team.run(|input| Ok(scripted(input)))?
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&outcome).map_err(|e| e.to_string())?
    );
    Ok(())
}
