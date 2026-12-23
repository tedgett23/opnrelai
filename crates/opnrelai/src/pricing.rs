//! What a request costs, and what we know about each provider's models.
use crate::providers::Kind;
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, sync::LazyLock};

/// USD per million tokens.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Price {
    pub input: f64,
    #[serde(default)]
    pub output: f64,
    /// Cached tokens cost the same as other input when these are missing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_1h: Option<f64>,
    /// Replaces the prices above for the whole request once the prompt is long enough.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub long: Option<Box<LongPrice>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "serde_json::Value")]
pub struct LongPrice {
    pub above: u64,
    #[serde(flatten)]
    pub price: Price,
}

/// Serde cannot read numbers through `flatten` while serde_json keeps their exact text, which the
/// Starlark crate switches on for the whole program.
impl TryFrom<serde_json::Value> for LongPrice {
    type Error = serde_json::Error;

    fn try_from(v: serde_json::Value) -> Result<Self, Self::Error> {
        Ok(Self { above: u64::deserialize(&v["above"])?, price: Price::deserialize(&v)? })
    }
}

/// Token counts in one shape, whichever API reported them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Usage {
    /// Every token the model read, including the cached ones counted below.
    pub input: u64,
    pub cache_read: u64,
    /// Every token written to the cache, including the one-hour ones.
    pub cache_write: u64,
    pub cache_write_1h: u64,
    pub output: u64,
    pub reasoning: u64,
    /// The amount charged in USD, when the provider says so itself.
    pub charged: Option<f64>,
}

impl Price {
    /// Billionths of a dollar.
    pub fn cost(&self, u: &Usage) -> i64 {
        if let Some(long) = self.long.as_deref().filter(|l| u.input > l.above) {
            return long.price.cost(u);
        }
        let plain = u.input.saturating_sub(u.cache_read).saturating_sub(u.cache_write);
        let write = self.cache_write.unwrap_or(self.input);
        let dollars_per_million = plain as f64 * self.input
            + u.cache_read as f64 * self.cache_read.unwrap_or(self.input)
            + u.cache_write.saturating_sub(u.cache_write_1h) as f64 * write
            + u.cache_write_1h as f64 * self.cache_write_1h.unwrap_or(write)
            + u.output as f64 * self.output;
        (dollars_per_million * 1000.0).round() as i64
    }

    pub fn long_above(self, above: u64) -> Box<LongPrice> {
        Box::new(LongPrice { above, price: self })
    }

    /// Some lists use -1 for "it depends".
    pub fn usable(self) -> Option<Self> {
        let long = self.long.as_ref().is_none_or(|l| l.price.valid());
        (self.valid() && long).then_some(self)
    }

    pub fn valid(&self) -> bool {
        [Some(self.input), Some(self.output), self.cache_read, self.cache_write, self.cache_write_1h]
            .into_iter()
            .flatten()
            .all(|p| (0.0..=1_000_000.0).contains(&p))
    }
}

pub fn dollars_to_nanos(dollars: f64) -> i64 {
    (dollars * 1e9).round() as i64
}

#[derive(Deserialize)]
pub struct Model {
    pub price: Price,
    pub max_output: Option<u64>,
    /// Accepts a reasoning effort setting.
    #[serde(default)]
    pub effort: bool,
    /// Rejects temperature and top_p.
    #[serde(default)]
    pub no_sampling: bool,
}

#[derive(Deserialize)]
struct Catalog {
    openai: HashMap<String, Model>,
    anthropic: HashMap<String, Model>,
}

/// Built by scripts/update-catalog.py.
static CATALOG: LazyLock<Catalog> =
    LazyLock::new(|| serde_json::from_str(include_str!("catalog.json")).expect("catalog.json is valid"));

pub fn known(kind: Kind, model: &str) -> Option<&'static Model> {
    match kind {
        Kind::OpenAi => CATALOG.openai.get(model),
        Kind::Anthropic => CATALOG.anthropic.get(model),
        // The others charge their own prices.
        _ => None,
    }
}

/// What a model accepts, which does not depend on who runs it.
pub fn traits(kind: Kind, model: &str) -> Option<&'static Model> {
    match kind {
        Kind::Azure | Kind::Bedrock => {
            let name = model.strip_prefix("anthropic.").or(model.strip_prefix("openai.")).unwrap_or(model);
            known(if kind.is_claude(model) { Kind::Anthropic } else { Kind::OpenAi }, name)
        }
        _ => known(kind, model),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn costs() {
        let p = &known(Kind::Anthropic, "claude-haiku-5-5").unwrap().price;
        // 1000 plain at $0.10, 8000 cached at $0.01, 500 output at $0.50, per million.
        let u = Usage { input: 9000, cache_read: 8000, output: 500, ..Default::default() };
        assert_eq!(p.cost(&u), 100_000 + 80_000 + 250_000);
        // Past 100k tokens the whole request costs more.
        let long = Usage { input: 200_000, ..Default::default() };
        assert_eq!(p.cost(&long), 100_000_000);
        let writes = Usage { input: 1000, cache_write: 1000, cache_write_1h: 400, ..Default::default() };
        assert_eq!(p.cost(&writes), 600 * 125 + 400 * 200);
    }

    #[test]
    fn missing_cache_prices_fall_back_to_input() {
        let p = Price { input: 2.0, output: 4.0, ..Default::default() };
        assert_eq!(p.cost(&Usage { input: 10, cache_read: 5, output: 1, ..Default::default() }), 24_000);
    }
}
