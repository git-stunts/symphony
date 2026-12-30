use super::{Object, Oid, Value, sha256_hex};
use symphony_core::model::RepoSlug;

fn oid(value: &Value) -> Option<()> {
    Oid::parse(value.as_str()?).ok().map(|_| ())
}

pub(super) fn valid(prior: &Value) -> Option<()> {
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
    for event in events {
        let mut fields = event.as_object()?.clone();
        let id = fields.remove("id")?;
        if event.get("repository") != prior.get("repository")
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
