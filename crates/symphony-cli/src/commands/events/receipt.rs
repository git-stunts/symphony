use super::{Object, Oid, Value, sha256_hex};
use symphony_core::model::RepoSlug;

fn oid(value: &Value) -> Option<()> {
    Oid::parse(value.as_str()?).ok().map(|_| ())
}

fn fingerprint(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f'))
}

pub(super) fn seal(record: &mut Object) {
    record.remove("integrity");
    record.insert("integrity".into(), digest(record).into());
}

pub(super) fn valid(prior: &Value) -> Option<()> {
    let mut payload = prior.as_object()?.clone();
    let integrity = payload.remove("integrity")?;
    if integrity.as_str()? != digest(&payload) {
        return None;
    }
    let sequence = prior.get("sequence")?.as_u64()?;
    let pending = prior.get("pending")?.as_bool()?;
    let events = prior.get("events")?.as_array()?;
    let coverage = prior.get("coverage")?;
    RepoSlug::parse(prior.get("repository")?.as_str()?).ok()?;
    oid(prior.get("cursor")?)?;
    if coverage.get("after")? != &Value::Null {
        oid(coverage.get("after")?)?;
    }
    let last = prior.get("last_processed")?;
    if sequence == 1 && pending {
        if last != &Value::Null {
            return None;
        }
    } else {
        oid(last)?;
    }
    if sequence == 0
        || pending == events.is_empty()
        || prior.get("receipt").is_some()
        || !matches!(coverage.get("state")?.as_str()?, "contiguous" | "gap")
        || !matches!(
            coverage.get("github")?.as_str()?,
            "not_requested" | "snapshot" | "gap" | "superseded"
        )
        || !matches!(
            prior.get("health")?.as_str()?,
            "healthy" | "gap" | "superseded"
        )
    {
        return None;
    }
    prior.get("observed_at")?.as_str()?;
    prior.get("epoch")?.as_u64()?;
    prior.get("duplicate")?.as_bool()?;
    if let Some(id) = prior.get("remote_id") {
        fingerprint(id.as_str()?).then_some(())?;
    }
    if let Some(ids) = prior.get("merged_ids") {
        for (key, seen) in ids.as_object()? {
            if !fingerprint(key) || !seen.as_bool()? {
                return None;
            }
        }
    }
    for event in events {
        let mut fields = event.as_object()?.clone();
        let id = fields.remove("id")?;
        let unbound = event.get("repository") == Some(&Value::Null)
            && event.get("source").and_then(oid).is_some();
        if (!unbound && event.get("repository") != prior.get("repository"))
            || event.get("concert") != prior.get("concert")
            || event.get("kind")?.as_str()?.is_empty()
            || id.as_str()? != digest(&fields)
        {
            return None;
        }
    }
    Some(())
}

pub(super) fn digest(fields: &Object) -> String {
    sha256_hex(Value::Object(fields.clone()).to_compact_string().as_bytes())
}
