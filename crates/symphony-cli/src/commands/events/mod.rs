//! Acknowledge one durable, consumer-specific batch at a time.
mod history;
mod options;
mod receipt;
mod remote;

use std::error::Error;
use std::io::Write;
use std::process::ExitCode;

use symphony_core::json::{
    JsonObject as Object, JsonValue as Value, parse_unique_json as parse_json,
};
use symphony_core::model::{ConcertState, Oid, RepoSlug};
use symphony_core::sha256::sha256_hex;

use self::options::Options;
use crate::adapters::{ClockAdapter, GitAdapter};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// Read the next batch, replay an unacknowledged batch or commit an acknowledgement.
pub fn run(args: &[String], mut out: impl Write, mut err: impl Write) -> ExitCode {
    if matches!(args, [s] if s=="--help") {
        return if writeln!(out, "{}", options::HELP).is_ok() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    let (opts, git, clock) = match setup(args) {
        Ok(context) => context,
        Err(e) => {
            let _ = writeln!(err, "events: {e}");
            return ExitCode::from(2);
        }
    };
    let result = deliver(&opts, &git, &clock);
    match result.and_then(|value| Ok(writeln!(out, "{}", value.to_compact_string())?)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let _ = writeln!(err, "events: {e}");
            ExitCode::FAILURE
        }
    }
}

fn setup(args: &[String]) -> Result<(Options, GitAdapter, ClockAdapter)> {
    let opts = Options::parse(args)?;
    let clock = ClockAdapter::from_env()?;
    let mut git = GitAdapter::discover(std::env::current_dir()?, clock.clone())?;
    git.use_original_objects();
    Ok((opts, git, clock))
}

// A receipt survives cleanup, but a reused concert name cannot silently
// transfer its pending batch to another repository.
fn binding(git: &GitAdapter, opts: &Options, record: &Object) -> Result<String> {
    let Some(tip) = git.ref_oid(&opts.concert.state_ref())? else {
        return Ok(git.zero_oid().to_owned());
    };
    let state = history::read_state(git, &tip)?;
    let repo = state.execution_repo.as_ref().map(RepoSlug::as_str);
    let expected = record.get("repository").and_then(Value::as_str);
    if state.concert_id != opts.concert || repo != expected {
        return Err("repository changed, select a new consumer".into());
    }
    Ok(tip)
}

fn deliver(opts: &Options, git: &GitAdapter, clock: &ClockAdapter) -> Result<Value> {
    let state_ref = opts.concert.state_ref();
    let reference = format!("refs/symphony-events/v1/{}/{}", opts.concert, opts.consumer);
    let old = git.ref_oid(&reference)?;
    let mut record = Object::from([
        ("version".into(), 1_u64.into()),
        ("consumer".into(), opts.consumer.as_str().into()),
        ("concert".into(), opts.concert.as_str().into()),
        ("sequence".into(), 0_u64.into()),
        ("last_processed".into(), Value::Null),
    ]);
    if let Some(oid) = &old {
        let prior = parse_json(&git.read_json_payload(oid)?)?;
        for key in ["version", "consumer", "concert"] {
            if prior.get(key) != record.get(key) {
                return Err("incompatible event receipt".into());
            }
        }
        receipt::valid(&prior).ok_or("invalid receipt")?;
        record = prior.as_object().ok_or("invalid receipt")?.clone();
        let pending = record
            .get("pending")
            .and_then(Value::as_bool)
            .ok_or("missing delivery status")?;
        if let Some(ack) = &opts.ack {
            if !pending || ack.as_str() != oid {
                return Err("stale or unknown receipt".into());
            }
            let expected = binding(git, opts, &record)?;
            record.insert("pending".into(), false.into());
            record.insert("last_processed".into(), oid.clone().into());
            record.insert("events".into(), Value::Array(Vec::new()));
            receipt::seal(&mut record);
            let response = Value::Object(record);
            git.ref_write_json_cas_with_verify(
                &reference,
                &response.to_compact_string(),
                Some(oid),
                "acknowledge concert events",
                &[(&state_ref, &expected)],
            )?;
            return Ok(response);
        }
        if pending {
            binding(git, opts, &record)?;
            record.insert("receipt".into(), oid.clone().into());
            return Ok(Value::Object(record));
        }
    } else if opts.ack.is_some() {
        return Err("unknown receipt".into());
    }

    record.remove("integrity");
    let events = observe(git, opts, &mut record)?;
    record.insert("observed_at".into(), clock.now_iso().into());
    let pending = !events.is_empty();
    record.insert("pending".into(), pending.into());
    record.insert("events".into(), Value::Array(events));
    let expected = record
        .get("cursor")
        .and_then(Value::as_str)
        .ok_or("missing state cursor")?
        .to_owned();
    if pending {
        let sequence = record
            .get("sequence")
            .and_then(Value::as_u64)
            .and_then(|n| n.checked_add(1))
            .ok_or("invalid sequence")?;
        record.insert("sequence".into(), sequence.into());
        receipt::seal(&mut record);
        let receipt = git.ref_write_json_cas_with_verify(
            &reference,
            &Value::Object(record.clone()).to_compact_string(),
            old.as_deref(),
            "receive concert events",
            &[(&state_ref, &expected)],
        )?;
        record.insert("receipt".into(), receipt.into());
    } else if git.ref_oid(&state_ref)?.as_ref() != Some(&expected)
        || git.ref_oid(&reference)? != old
    {
        return Err("state or consumer changed during observation, retry".into());
    }
    Ok(Value::Object(record))
}

fn source(git: &GitAdapter, opts: &Options, record: &mut Object) -> Result<(String, ConcertState)> {
    let reference = opts.concert.state_ref();
    let tip = git
        .ref_oid(&reference)?
        .ok_or("concert state unavailable")?;
    let state = history::read_state(git, &tip)?;
    if state.concert_id != opts.concert {
        return Err("state identity mismatch".into());
    }
    let repo = state
        .execution_repo
        .as_ref()
        .ok_or("concert has no execution repository")?;
    if record
        .get("repository")
        .is_some_and(|r| r.as_str() != Some(repo.as_str()))
    {
        return Err("repository changed, select a new consumer".into());
    }
    record.insert("repository".into(), repo.as_str().into());
    Ok((tip, state))
}

fn observe(git: &GitAdapter, opts: &Options, record: &mut Object) -> Result<Vec<Value>> {
    let (mut tip, mut state) = source(git, opts, record)?;
    let initial_tip = tip.clone();
    let wake = if let Some(request) = &opts.subscription {
        let repo = state.execution_repo.as_ref().ok_or("missing repository")?;
        let observed = remote::wait(repo, request);
        // A wait may span many local transitions. Freeze the local cut
        // after it returns, even if the remote result is a duplicate.
        (tip, state) = source(git, opts, record)?;
        Some(observed)
    } else {
        None
    };
    let repo = state.execution_repo.as_ref().ok_or("missing repository")?;
    let previous = record
        .get("cursor")
        .and_then(Value::as_str)
        .map(Oid::parse)
        .transpose()?;
    let mut batch = history::collect(git, &state, &tip, previous.as_ref(), &initial_tip)?;
    if batch.health == "gap" {
        record.remove("remote_id");
        record.remove("merged_ids");
    }
    let mut coverage = Object::from([
        (
            "state".into(),
            Value::from(if batch.health == "gap" {
                "gap"
            } else {
                "contiguous"
            }),
        ),
        ("github".into(), "not_requested".into()),
        (
            "after".into(),
            Value::from(previous.as_ref().map(Oid::as_str)),
        ),
    ]);
    record.insert("cursor".into(), tip.into());
    record.insert("epoch".into(), state.epoch.into());
    record.insert("duplicate".into(), false.into());
    if let Some(observed) = wake {
        coverage.insert(
            "github".into(),
            Value::from(if observed.health == "healthy" {
                "snapshot"
            } else {
                observed.health
            }),
        );
        append_remote(&mut batch, observed, repo.as_str(), record)?;
    }
    record.insert("coverage".into(), Value::Object(coverage));
    record.insert("health".into(), batch.health.into());
    for e in &mut batch.events {
        if let Value::Object(fields) = e {
            fields
                .entry("repository".into())
                .or_insert_with(|| repo.as_str().into());
            fields.insert("concert".into(), opts.concert.as_str().into());
            let id = receipt::digest(fields);
            fields.insert("id".into(), id.into());
        }
    }
    Ok(batch.events)
}

struct Batch {
    health: &'static str,
    events: Vec<Value>,
}

fn append_remote(
    batch: &mut Batch,
    mut observed: Batch,
    repo: &str,
    record: &mut Object,
) -> Result<()> {
    for event in &mut observed.events {
        if let Value::Object(o) = event {
            o.insert("repository".into(), repo.into());
        }
    }
    let fingerprint = sha256_hex(
        Value::Array(observed.events.clone())
            .to_compact_string()
            .as_bytes(),
    );
    let duplicate = record.get("remote_id").and_then(Value::as_str) == Some(&fingerprint);
    record.insert("duplicate".into(), duplicate.into());
    record.insert("remote_id".into(), fingerprint.into());
    if !duplicate || observed.health != "healthy" {
        let mut merged = record
            .get("merged_ids")
            .map(|v| v.as_object().cloned().ok_or("invalid merged IDs"))
            .transpose()?
            .unwrap_or_default();
        for event in observed.events {
            if event.get("kind").and_then(Value::as_str) == Some("pr_merged")
                && merged
                    .insert(
                        receipt::digest(event.as_object().ok_or("invalid merge")?),
                        true.into(),
                    )
                    .is_some()
            {
                continue;
            }
            batch.events.push(event);
        }
        if !merged.is_empty() {
            record.insert("merged_ids".into(), Value::Object(merged));
        }
    }
    if batch.health == "healthy" {
        batch.health = observed.health;
    }
    Ok(())
}
