//! Validate a single subscription or acknowledgement before any effects.
use std::collections::BTreeMap;

use symphony_core::model::{ConcertId, Oid};

use super::Result;

pub(super) const HELP: &str = "usage: git symphony events --concert ID --consumer NAME [--ack RECEIPT | --pr N --head SHA --timeout SECONDS [--by LOGIN]] [--json]";

pub(super) struct Options {
    pub concert: ConcertId,
    pub consumer: ConcertId,
    pub ack: Option<Oid>,
    pub subscription: Option<Subscription>,
}

pub(super) struct Subscription {
    pub pr: u64,
    pub head: Oid,
    pub timeout: u64,
    pub reviewer: Option<String>,
}

pub(super) fn parse_head(raw: &str) -> Option<Oid> {
    let oid = Oid::parse(raw).ok()?;
    (raw.len() == 40 && !oid.is_zero()).then_some(oid)
}

impl Options {
    pub(super) fn parse(args: &[String]) -> Result<Self> {
        let mut flags = BTreeMap::new();
        let mut iter = args.iter();
        while let Some(key) = iter.next() {
            if key == "--json" {
                continue;
            }
            let value = iter.next().ok_or(HELP)?;
            if flags.insert(key.as_str(), value.as_str()).is_some() {
                return Err(HELP.into());
            }
        }
        let concert = ConcertId::parse(flags.remove("--concert").ok_or(HELP)?)?;
        let consumer = ConcertId::parse(flags.remove("--consumer").ok_or(HELP)?)?;
        for name in [concert.as_str(), consumer.as_str()] {
            // Git reserves the literal byte suffix on ref components.
            if name.contains("..") || name.as_bytes().ends_with(b".lock") {
                return Err("invalid Git ref component in concert or consumer".into());
            }
        }
        if consumer.as_str().ends_with('.') {
            return Err("consumer ends the Git ref and cannot end with a period".into());
        }
        let ack = flags.remove("--ack").map(Oid::parse).transpose()?;
        let subscription = if let Some(number) = flags.remove("--pr") {
            let pr = number.parse::<u64>()?;
            let head = parse_head(flags.remove("--head").ok_or(HELP)?).ok_or(HELP)?;
            let timeout = flags.remove("--timeout").ok_or(HELP)?.parse::<u64>()?;
            let reviewer = flags.remove("--by").map(str::to_owned);
            if ack.is_some()
                || pr == 0
                || !(1..=600).contains(&timeout)
                || reviewer.as_ref().is_some_and(|name| {
                    name.is_empty()
                        || name.starts_with('-')
                        || name.len() > 100
                        || !name
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_[]".contains(&b))
                })
            {
                return Err(HELP.into());
            }
            Some(Subscription {
                pr,
                head,
                timeout,
                reviewer,
            })
        } else {
            None
        };
        if !flags.is_empty() {
            return Err(HELP.into());
        }
        Ok(Self {
            concert,
            consumer,
            ack,
            subscription,
        })
    }
}
