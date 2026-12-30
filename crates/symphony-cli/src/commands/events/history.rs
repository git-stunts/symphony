//! Replay first-parent concert transitions, preserving the Git source position.
use super::{Batch, GitAdapter, Object, Result, Value};
use symphony_core::model::{ConcertState, IssueId, Oid};

pub(super) fn read_state(git: &GitAdapter, tip: &str) -> Result<ConcertState> {
    let payload = super::parse_json(&git.read_json_payload(tip)?)?;
    Ok(ConcertState::from_json(&payload)?)
}

fn local_head(git: &GitAdapter, head: &Oid) -> Result<Value> {
    if head.is_zero() || head.as_str().len() != git.zero_oid().len() {
        return Err("invalid local event head".into());
    }
    Ok(head.as_str().into())
}

fn lineage(
    git: &GitAdapter,
    tip: &str,
    previous: Option<&Oid>,
    batch: &mut Batch,
) -> Result<Vec<String>> {
    let mut next = tip.to_owned();
    let mut chain = Vec::new();
    while previous.map(Oid::as_str) != Some(&next) {
        chain.push(next.clone());
        let parents = git.commit_parents(&next, None)?;
        if !git.parents_match(&next, &parents)? {
            return Err(
                "shallow or grafted concert history, restore parents before retrying".into(),
            );
        }
        match parents.as_slice() {
            [parent] => next.clone_from(parent),
            [] if previous.is_none() => break,
            _ => {
                batch.health = "gap";
                batch.events.push(Value::Object(Object::from([
                    ("kind".into(), "history_gap".into()),
                    ("reason".into(), "broken_lineage".into()),
                    ("source".into(), tip.into()),
                ])));
                break;
            }
        }
    }
    Ok(chain)
}

pub(super) fn collect(
    git: &GitAdapter,
    state: &ConcertState,
    tip: &str,
    previous: Option<&Oid>,
    initial_tip: &str,
) -> Result<Batch> {
    let mut batch = Batch {
        health: "healthy",
        events: Vec::new(),
    };
    let chain = lineage(git, tip, previous, &mut batch)?;
    let mut bound = previous.is_some() && batch.health == "healthy";
    if previous.map(Oid::as_str) != Some(initial_tip) && !chain.iter().any(|oid| oid == initial_tip)
    {
        batch.health = "gap";
        batch.events.push(Value::Object(Object::from([
            ("kind".into(), "history_gap".into()),
            ("reason".into(), "state_replaced_during_wait".into()),
            ("expected".into(), initial_tip.into()),
            ("source".into(), tip.into()),
        ])));
    }
    for oid in chain.iter().rev() {
        let snapshot = read_state(git, oid)?;
        bound |= snapshot.execution_repo.is_some();
        if snapshot.concert_id != state.concert_id
            || (bound && snapshot.execution_repo != state.execution_repo)
        {
            return Err("history identity mismatch".into());
        }
        let subject = git.commit_subject(oid, None)?;
        let prefix = format!("symphony({}): ", state.concert_id);
        let action = subject.strip_prefix(&prefix).unwrap_or_default();
        let mut words = action.split_whitespace();
        let mut base = Object::from([("source".into(), oid.clone().into())]);
        if !bound {
            base.insert("repository".into(), Value::Null);
        }
        match words.next() {
            Some(kind @ ("merged" | "park" | "reclaim")) => {
                let raw = words.next().unwrap_or_default();
                // Bare legacy claim numbers do not prove the original repository.
                let Ok(issue) = IssueId::parse(raw) else {
                    batch.health = "gap";
                    base.insert("reason".into(), "unqualified_issue".into());
                    emit(&mut batch, &base, "history_gap");
                    continue;
                };
                if let Some(repo) = &snapshot.execution_repo
                    && !issue.repo().eq_ignore_case(repo)
                {
                    batch.health = "gap";
                    base.insert("reason".into(), "foreign_issue".into());
                    emit(&mut batch, &base, "history_gap");
                    continue;
                }
                base.insert("issue".into(), issue.as_str().into());
                if kind == "park" && !words.any(|word| word == "claimed=true") {
                    // Older subjects omit claim status. Wake the consumer
                    // without inferring a release from parking alone.
                    emit(&mut batch, &base, "state_changed");
                    continue;
                }
                if kind == "merged" {
                    let head = snapshot
                        .train_issues
                        .get(snapshot.active_train.slug.as_str())
                        .and_then(|records| records.last())
                        .filter(|r| r.issue == issue.as_str() || r.issue == raw)
                        .and_then(|r| r.merge_sha.as_deref())
                        .ok_or("missing merge SHA")?;
                    base.insert("head".into(), local_head(git, &Oid::parse(head)?)?);
                    emit(&mut batch, &base, "worker_completed");
                    emit(&mut batch, &base, "train_changed");
                }
                emit(&mut batch, &base, "capacity_released");
            }
            Some("record-review") => {
                let review = words
                    .next()
                    .and_then(|slug| snapshot.train_reviews.get(slug))
                    .and_then(|reviews| reviews.last())
                    .ok_or("missing train review")?;
                base.insert("head".into(), local_head(git, &review.sha)?);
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
