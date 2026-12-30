//! A bounded gh-wait subscription and a single post-wake PR reconciliation.
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::options::{Subscription, parse_head};
use super::{Batch, Object, Value, parse_json};
use symphony_core::model::RepoSlug;

const CAP: u64 = 1024 * 1024;

fn invoke(command: &mut Command, budget: Duration) -> Option<(i32, String)> {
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
    (u64::try_from(size.ok()?).ok()? <= CAP).then_some((status.code()?, text))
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
    let wake = wait.and_then(|(code, raw)| terminal(code, &raw, request, &url));
    let snapshot = invoke(
        Command::new("gh").args(["pr", "view", &url, "--json", "number,headRefOid,state"]),
        Duration::from_secs(15),
    )
    .and_then(|(ok, s)| (ok == 0).then(|| parse_json(&s).ok()).flatten());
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
        .and_then(parse_head);
    let state = snapshot
        .and_then(|v| v.get("state"))
        .and_then(Value::as_str);
    if let Some(state @ ("OPEN" | "MERGED" | "CLOSED")) = state {
        fields.insert("pr_state".into(), state.into());
    } else {
        return batch("gap", fields, "source_gap", "snapshot_unavailable");
    }
    let changed_head = if let Some(actual) = actual {
        fields.insert("actual".into(), actual.as_str().into());
        actual != request.head
    } else {
        return batch("gap", fields, "source_gap", "snapshot_unavailable");
    };
    let mut observed = match (outcome, request.reviewer.is_some()) {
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
    if changed_head {
        let mut changed = batch("superseded", fields, "superseded", "head_changed");
        if observed.health == "gap" && outcome != Some("superseded") {
            changed.health = "gap";
            changed.events.extend(observed.events);
        }
        return changed;
    }
    // The head may have moved away and back between the two observations.
    // Keep the wake's actual head separate from the merge snapshot.
    if outcome == Some("superseded")
        && let Some(other) = wake
            .and_then(|w| w.get("actual"))
            .and_then(Value::as_str)
            .and_then(parse_head)
    {
        let mut prior = fields.clone();
        prior.remove("pr_state");
        prior.insert("actual".into(), other.as_str().into());
        observed = batch("superseded", prior, "superseded", "head_changed");
    }
    if state == Some("MERGED") {
        fields.remove("reviewer");
        fields.insert("kind".into(), "pr_merged".into());
        observed.events.push(Value::Object(fields));
    }
    observed
}

fn batch(health: &'static str, mut fields: Object, kind: &str, result: &str) -> Batch {
    fields.insert("kind".into(), kind.into());
    fields.insert("result".into(), result.into());
    Batch {
        health,
        events: vec![Value::Object(fields)],
    }
}
fn terminal(code: i32, raw: &str, request: &Subscription, url: &str) -> Option<Value> {
    let rows = raw
        .lines()
        .map(parse_json)
        .collect::<std::result::Result<Vec<_>, _>>()
        .ok()?;
    let [first, snapshots @ .., last] = rows.as_slice() else {
        return None;
    };
    let run = first.get("run")?.as_str()?;
    if run.is_empty()
        || first.get("event")?.as_str()? != "run"
        || first.get("seq")?.as_u64()? != 0
        || last.get("event")?.as_str()? != "end"
        || last.get("status")?.as_i64()? != i64::from(code)
    {
        return None;
    }
    for (seq, row) in (2..).zip(rows.iter().skip(1)) {
        if row.get("run")?.as_str()? != run || row.get("seq")?.as_u64()? != seq {
            return None;
        }
    }
    let (stop, prior) = snapshots.split_last()?;
    for row in snapshots {
        let schema = row.get("_schema")?;
        if row.get("event")?.as_str()? != "result"
            || schema.get("id")?.as_str()? != "gh-wait.snapshot"
            || schema.get("version")?.as_str()? != "1.1.0"
            || row.get("pr")?.as_str()? != url
            || row.get("head")?.as_str()? != request.head.as_str()
        {
            return None;
        }
    }
    for row in prior {
        if row.get("outcome")?.as_str()? != "waiting"
            || !matches!(row.get("trigger")?.as_str()?, "attach" | "event")
            || parse_head(row.get("actual")?.as_str()?)? != request.head
        {
            return None;
        }
    }
    if stop.get("trigger")?.as_str()? != "stop" {
        return None;
    }
    let outcome = stop.get("outcome")?.as_str()?;
    let expected = match outcome {
        "passed" | "reviewed" => 0,
        "failed" | "no_success" => 1,
        "unavailable" => 2,
        "superseded" => 5,
        "closed" => 6,
        "timeout" => 8,
        "disconnected" => 9,
        "interrupted" => 130,
        _ => return None,
    };
    if matches!(expected, 0 | 1 | 6) && stop.get("actual")?.as_str()? != request.head.as_str() {
        return None;
    }
    if expected == 5 && parse_head(stop.get("actual")?.as_str()?)? == request.head {
        return None;
    }
    (code == expected).then(|| stop.clone())
}
