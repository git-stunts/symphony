//! Replay first-parent concert transitions, preserving the Git source position.
use super::{Batch, GitAdapter, Object, Result, Value};
use symphony_core::model::{ConcertState, IssueId, Oid};

pub(super) fn collect(
    git: &GitAdapter,
    state: &ConcertState,
    tip: &str,
    previous: Option<&Oid>,
) -> Result<Batch> {
    let mut batch = Batch {
        health: "healthy",
        events: Vec::new(),
    };
    let mut next = tip.to_owned();
    let mut chain = Vec::new();
    while previous.map(Oid::as_str) != Some(&next) {
        chain.push(next.clone());
        let parents = git.commit_parents(&next, None)?;
        match parents.as_slice() {
            [parent] => next.clone_from(parent),
            [] if git.has_stored_parent(&next)? => {
                return Err(
                    "shallow concert history, fetch missing parents before retrying".into(),
                );
            }
            [] if previous.is_none() => break,
            _ => {
                batch.health = "gap";
                batch.events.push(Value::Object(Object::from([
                    ("kind".into(), "history_gap".into()),
                    ("source".into(), tip.into()),
                ])));
                break;
            }
        }
    }
    for oid in chain.iter().rev() {
        let subject = git.commit_subject(oid, None)?;
        let prefix = format!("symphony({}): ", state.concert_id);
        let action = subject.strip_prefix(&prefix).unwrap_or_default();
        let mut words = action.split_whitespace();
        let mut base = Object::from([("source".into(), oid.clone().into())]);
        match words.next() {
            Some(kind @ ("merged" | "park" | "reclaim")) => {
                let issue = IssueId::parse(words.next().ok_or("missing task")?)?;
                base.insert("issue".into(), issue.as_str().into());
                if kind == "merged" {
                    let snapshot = ConcertState::from_json_str(&git.read_json_payload(oid)?)?;
                    let head = snapshot
                        .train_issues
                        .values()
                        .flatten()
                        .find(|r| r.issue == issue.as_str())
                        .and_then(|r| r.merge_sha.as_deref())
                        .ok_or("missing merge SHA")?;
                    base.insert("head".into(), Oid::parse(head)?.as_str().into());
                    emit(&mut batch, &base, "worker_completed");
                    emit(&mut batch, &base, "train_changed");
                }
                emit(&mut batch, &base, "capacity_released");
            }
            Some("record-review") => {
                let snapshot = ConcertState::from_json_str(&git.read_json_payload(oid)?)?;
                let review = words
                    .next()
                    .and_then(|slug| snapshot.train_reviews.get(slug))
                    .and_then(|reviews| reviews.last())
                    .ok_or("missing train review")?;
                base.insert("head".into(), review.sha.as_str().into());
                emit(&mut batch, &base, "review_changed");
            }
            Some("flip" | "mark-landed" | "eject" | "init") => {
                emit(&mut batch, &base, "train_changed");
            }
            _ => emit(&mut batch, &base, "state_changed"),
        }
    }
    Ok(batch)
}

fn emit(batch: &mut Batch, base: &Object, kind: &str) {
    let mut event = base.clone();
    event.insert("kind".into(), kind.into());
    batch.events.push(Value::Object(event));
}
