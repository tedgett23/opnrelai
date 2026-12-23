//! Decides which provider and key to try, in what order, and remembers which ones are struggling.
use crate::snapshot::{Provider, ProviderKey, Route};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use uuid::Uuid;

const MAX_ATTEMPTS: usize = 10;
const KEYS_PER_TARGET: usize = 3;
/// Consecutive failures before a provider is moved to the back of the line.
const FAILURES: u32 = 3;
const PROVIDER_REST: Duration = Duration::from_secs(15);

#[derive(Clone)]
pub struct Attempt {
    pub provider: Arc<Provider>,
    pub key: Option<Arc<ProviderKey>>,
    pub model: String,
    /// No other key exists for this provider, so a brief failure deserves a second try.
    pub only_key: bool,
}

/// Health as this node sees it. Struggling providers and keys are tried last, never skipped, so a
/// wrong guess here cannot turn into an outage.
#[derive(Default)]
pub struct Health(Mutex<HashMap<Uuid, State>>);

#[derive(Default)]
struct State {
    failures: u32,
    resting_until: Option<Instant>,
}

impl Health {
    pub fn plan(&self, route: &Route) -> Vec<Attempt> {
        let now = Instant::now();
        let health = self.0.lock().unwrap();
        let resting = |id: &Uuid| health.get(id).and_then(|s| s.resting_until).is_some_and(|t| t > now);
        let (mut ready, mut tired) = (Vec::new(), Vec::new());
        for tier in &route.tiers {
            for target in shuffle(tier, |t| t.weight) {
                let provider = &target.provider;
                let mut add = |key: Option<Arc<ProviderKey>>| {
                    let rest = resting(&provider.id) || key.as_ref().is_some_and(|k| resting(&k.id));
                    let only_key = provider.keys.len() <= 1;
                    let a = Attempt { provider: provider.clone(), key, model: target.model.clone(), only_key };
                    if rest { &mut tired } else { &mut ready }.push(a);
                };
                if provider.keys.is_empty() {
                    add(None);
                }
                for key in shuffle(&provider.keys, |k| k.weight).into_iter().take(KEYS_PER_TARGET) {
                    add(Some(key.clone()));
                }
            }
        }
        ready.append(&mut tired);
        ready.truncate(MAX_ATTEMPTS);
        ready
    }

    pub fn succeeded(&self, a: &Attempt) {
        let mut health = self.0.lock().unwrap();
        health.remove(&a.provider.id);
        if let Some(k) = &a.key {
            health.remove(&k.id);
        }
    }

    pub fn provider_failed(&self, a: &Attempt) {
        let mut health = self.0.lock().unwrap();
        let s = health.entry(a.provider.id).or_default();
        s.failures += 1;
        if s.failures >= FAILURES {
            s.resting_until = Some(Instant::now() + PROVIDER_REST);
        }
    }

    /// The key was rate limited or rejected.
    pub fn rest_key(&self, a: &Attempt, time: Duration) {
        if let Some(k) = &a.key {
            let until = Instant::now() + time.min(Duration::from_secs(60));
            self.0.lock().unwrap().entry(k.id).or_default().resting_until = Some(until);
        }
    }
}

/// Random order in which an item with twice the weight is twice as likely to come first.
fn shuffle<T>(items: &[T], weight: impl Fn(&T) -> i32) -> Vec<&T> {
    let mut keyed: Vec<_> =
        items.iter().map(|i| (fastrand::f64().max(f64::MIN_POSITIVE).ln() / f64::from(weight(i).max(1)), i)).collect();
    keyed.sort_by(|a, b| b.0.total_cmp(&a.0));
    keyed.into_iter().map(|(_, i)| i).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{providers::Kind, snapshot::Target};

    fn target(name: &str, keys: usize, weight: i32) -> Target {
        let keys = (0..keys)
            .map(|_| Arc::new(ProviderKey { id: Uuid::now_v7(), secret: "k".parse().unwrap(), weight: 1 }))
            .collect();
        let provider = Arc::new(Provider { id: Uuid::now_v7(), keys, ..Provider::empty(name, Kind::Custom) });
        Target { provider, model: "m".into(), weight }
    }

    fn names(plan: &[Attempt]) -> Vec<&str> {
        plan.iter().map(|a| a.provider.name.as_str()).collect()
    }

    #[test]
    fn tiers_run_in_order_and_struggling_providers_go_last() {
        let route = Route { tiers: vec![vec![target("a", 2, 1)], vec![target("b", 0, 1)]] };
        let h = Health::default();
        let plan = h.plan(&route);
        assert_eq!(names(&plan), ["a", "a", "b"]);
        h.rest_key(&plan[0], Duration::from_secs(5));
        let after = h.plan(&route);
        assert_eq!(names(&after), ["a", "b", "a"]);
        assert_eq!(after[2].key.as_ref().unwrap().id, plan[0].key.as_ref().unwrap().id);
        for _ in 0..FAILURES {
            h.provider_failed(&plan[0]);
        }
        assert_eq!(names(&h.plan(&route)), ["b", "a", "a"]);
        h.succeeded(&plan[0]);
        assert_eq!(names(&h.plan(&route)), ["a", "a", "b"]);
    }

    #[test]
    fn weights_share_traffic() {
        let route = Route { tiers: vec![vec![target("heavy", 0, 9), target("light", 0, 1)]] };
        let h = Health::default();
        let heavy = (0..5000).filter(|_| h.plan(&route)[0].provider.name == "heavy").count();
        assert!((4300..4700).contains(&heavy), "{heavy}");
    }
}
