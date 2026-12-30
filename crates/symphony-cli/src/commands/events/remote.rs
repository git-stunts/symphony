//! A bounded gh-wait subscription and a single post-wake PR reconciliation.
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::{Batch, Object, Value, options::Subscription, parse_json};
use symphony_core::model::{Oid, RepoSlug};

const CAP: u64 = 1024 * 1024;

fn invoke(command: &mut Command, budget: Duration) -> Option<(bool, String)> {
    let start = Instant::now();
    let mut child = command
        .env("GH_PROMPT_DISABLED", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let pipe = child.stdout.take()?;
    let (send, recv) = mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let size = pipe.take(CAP + 1).read_to_string(&mut text);
        let _ = send.send((size, text));
    });
    let result = recv.recv_timeout(budget.saturating_sub(start.elapsed()));
    // A child may close stdout before exiting or exceed the output cap.
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if start.elapsed() < budget && result.is_ok() => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let (size, text) = result.ok()?;
    (u64::try_from(size.ok()?).ok()? <= CAP).then_some((status.success(), text))
}

pub(super) fn wait(repo: &RepoSlug, request: &Subscription) -> Batch {
    let url = format!("https://github.com/{repo}/pull/{}", request.pr);
    let mut cmd = Command::new("gh-wait");
    let mode = if request.reviewer.is_some() {
        "review"
    } else {
        "checks"
    };
    cmd.args([
        mode,
        &url,
        "--head",
        request.head.as_str(),
        "--timeout",
        &request.timeout.to_string(),
    ]);
    if let Some(by) = &request.reviewer {
        cmd.args(["--by", by]);
    }
    let wait = invoke(&mut cmd, Duration::from_secs(request.timeout + 5));
    let wake = wait.and_then(|(_, raw)| {
        raw.lines()
            .rev()
            .filter_map(|l| parse_json(l).ok())
            .find(|v| v.get("event").and_then(Value::as_str) == Some("result"))
    });
    let snapshot = invoke(
        Command::new("gh").args(["pr", "view", &url, "--json", "number,headRefOid,state"]),
        Duration::from_secs(15),
    )
    .and_then(|(ok, s)| ok.then(|| parse_json(&s).ok()).flatten());
    reconcile(request, &url, wake.as_ref(), snapshot.as_ref())
}

fn reconcile(
    request: &Subscription,
    url: &str,
    wake: Option<&Value>,
    snapshot: Option<&Value>,
) -> Batch {
    let head = request.head.as_str();
    let mut fields = Object::from([
        ("pr".into(), request.pr.into()),
        ("head".into(), head.into()),
    ]);
    if let Some(by) = &request.reviewer {
        fields.insert("reviewer".into(), by.clone().into());
    }
    let outcome = wake
        .filter(|e| {
            e.get("head").and_then(Value::as_str) == Some(head)
                && e.get("pr").and_then(Value::as_str) == Some(url)
        })
        .and_then(|e| e.get("outcome"))
        .and_then(Value::as_str);
    let snapshot = snapshot.filter(|v| v.get("number").and_then(Value::as_u64) == Some(request.pr));
    let actual = snapshot
        .and_then(|v| v.get("headRefOid"))
        .and_then(Value::as_str)
        .filter(|s| s.len() == 40)
        .and_then(|s| Oid::parse(s).ok());
    let state = snapshot
        .and_then(|v| v.get("state"))
        .and_then(Value::as_str);
    if let Some(state @ ("OPEN" | "MERGED" | "CLOSED")) = state {
        fields.insert("pr_state".into(), state.into());
    } else {
        return batch("gap", fields, "source_gap", "snapshot_unavailable");
    }
    if let Some(actual) = actual {
        fields.insert("actual".into(), actual.as_str().into());
        if actual != request.head || outcome == Some("superseded") {
            return batch("superseded", fields, "superseded", "head_changed");
        }
    } else {
        return batch("gap", fields, "source_gap", "snapshot_unavailable");
    }
    let mut batch = match (outcome, request.reviewer.is_some()) {
        (Some(result @ ("passed" | "failed" | "no_success")), false) => {
            batch("healthy", fields.clone(), "check_result", result)
        }
        (Some("reviewed"), true) => batch("healthy", fields.clone(), "review_changed", "reviewed"),
        (Some("closed"), _) if matches!(state, Some("CLOSED" | "MERGED")) => {
            batch("healthy", fields.clone(), "pr_closed", "closed")
        }
        (Some(result @ ("timeout" | "disconnected" | "interrupted" | "unavailable")), _) => {
            batch("gap", fields.clone(), "source_gap", result)
        }
        _ => batch("gap", fields.clone(), "source_gap", "unverified_wake"),
    };
    if state == Some("MERGED") {
        fields.insert("kind".into(), "pr_merged".into());
        batch.events.push(Value::Object(fields));
    }
    batch
}

fn batch(health: &'static str, mut fields: Object, kind: &str, result: &str) -> Batch {
    fields.insert("kind".into(), kind.into());
    fields.insert("result".into(), result.into());
    Batch {
        health,
        events: vec![Value::Object(fields)],
    }
}
