//! What models providers have and what they cost, refreshed every day.
use crate::{pricing::Price, snapshot::Kind, state::AppState};
use anyhow::{Context, Result, ensure};
use http::StatusCode;
use serde::{Deserialize, Deserializer, de};
use serde_json::Value;
use sqlx::{PgConnection, types::Json};
use std::{collections::HashMap, fmt, time::Duration};
use uuid::Uuid;

/// What the public list says, by LiteLLM's name for the provider.
type PriceList = HashMap<String, Listed>;

#[derive(Default)]
struct Listed {
    prices: HashMap<String, Price>,
    /// How many tokens a model can read.
    contexts: HashMap<String, i64>,
}

/// Custom endpoints the price list knows, and what it calls them.
const HOSTS: &[(&str, &str)] = &[
    ("api.openai.com", "openai"),
    ("api.anthropic.com", "anthropic"),
    ("api.groq.com", "groq"),
    ("api.together.xyz", "together_ai"),
    ("api.together.ai", "together_ai"),
    ("api.mistral.ai", "mistral"),
    ("api.fireworks.ai", "fireworks_ai"),
    ("api.deepseek.com", "deepseek"),
    ("api.x.ai", "xai"),
    ("api.perplexity.ai", "perplexity"),
    ("api.cerebras.ai", "cerebras"),
    ("api.deepinfra.com", "deepinfra"),
    ("api.novita.ai", "novita"),
    ("api.sambanova.ai", "sambanova"),
    ("api.moonshot.ai", "moonshot"),
    ("api.z.ai", "zai"),
    ("generativelanguage.googleapis.com", "gemini"),
    ("ai-gateway.vercel.sh", "vercel_ai_gateway"),
];

fn list_name(kind: Kind, base_url: &str) -> Option<&'static str> {
    match kind {
        Kind::OpenAi => Some("openai"),
        Kind::Anthropic => Some("anthropic"),
        // Publishes its own prices.
        Kind::OpenRouter => None,
        Kind::Custom => {
            let url = reqwest::Url::parse(base_url).ok()?;
            HOSTS.iter().find(|(host, _)| url.host_str() == Some(host)).map(|(_, name)| *name)
        }
    }
}

// ---- Daily refresh ----

/// Safe to run on every node at once.
pub async fn run(state: AppState) {
    loop {
        if let Err(e) = refresh(&state).await {
            tracing::warn!("could not refresh models and prices: {e:#}");
        }
        tokio::time::sleep(Duration::from_secs(600)).await;
    }
}

async fn refresh(state: &AppState) -> Result<()> {
    // Left behind by providers that are gone.
    sqlx::query("delete from refreshes where due_at < now() - interval '7 days'").execute(&state.db).await?;
    if let Some(url) = &state.config.price_list_url {
        let what = format!("prices {url}");
        if claim(state, &what).await? {
            match refresh_list(state, url).await {
                Ok(count) => tracing::info!("refreshed the price list: {count} models"),
                Err(e) => {
                    tracing::warn!("could not refresh the price list, keeping the last one: {e:#}");
                    retry_later(state, &what).await?;
                }
            }
        }
    }
    let providers: Vec<(Uuid, String)> =
        sqlx::query_as("select id, name from providers where enabled order by id").fetch_all(&state.db).await?;
    for (id, name) in providers {
        if claim(state, &id.to_string()).await?
            && let Err(e) = sync(state, id, true).await
        {
            tracing::info!("could not refresh the models of provider {name}: {e:#}");
            retry_later(state, &id.to_string()).await?;
        }
    }
    state.refresh().await
}

/// Whether it is due, and now ours to do.
async fn claim(state: &AppState, what: &str) -> Result<bool> {
    let q = "insert into refreshes as r (what, due_at) values ($1, now() + interval '1 day')
             on conflict (what) do update set due_at = excluded.due_at where r.due_at <= now()";
    Ok(sqlx::query(q).bind(what).execute(&state.db).await?.rows_affected() > 0)
}

async fn retry_later(state: &AppState, what: &str) -> Result<()> {
    let q = "update refreshes set due_at = now() + interval '3 hours' where what = $1";
    sqlx::query(q).bind(what).execute(&state.db).await?;
    Ok(())
}

async fn body(mut res: reqwest::Response, max_mb: usize) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = res.chunk().await.context("The model list was cut off")? {
        body.extend_from_slice(&chunk);
        ensure!(body.len() <= max_mb * 1024 * 1024, "The model list is too large");
    }
    Ok(body)
}

// ---- The public price list ----

async fn refresh_list(state: &AppState, url: &str) -> Result<usize> {
    let res = state.http.get(url).timeout(Duration::from_secs(60)).send().await?.error_for_status()?;
    // A redirect is not followed, and counts as success to the line above.
    ensure!(res.status().is_success(), "the server answered {}", res.status());
    let body = body(res, 64).await?;
    let list = tokio::task::spawn_blocking(move || read_list(&body)).await??;
    let count = list.values().map(|l| l.prices.len()).sum();
    ensure!(count > 0, "it has no prices for any provider we know");
    let mut tx = state.db.begin().await?;
    for (provider, l) in &list {
        let q = "insert into price_list (provider, prices, contexts) values ($1, $2, $3)
                 on conflict (provider) do update set prices = excluded.prices, contexts = excluded.contexts";
        sqlx::query(q).bind(provider).bind(Json(&l.prices)).bind(Json(&l.contexts)).execute(&mut *tx).await?;
    }
    let providers: Vec<(Uuid, String, String)> =
        sqlx::query_as("select id, kind, base_url from providers order by id").fetch_all(&mut *tx).await?;
    for (id, kind, base_url) in providers {
        if let Some(kind) = Kind::parse(&kind) {
            apply_list(&mut tx, id, kind, &base_url).await?;
        }
    }
    tx.commit().await?;
    Ok(count)
}

/// Copies what the price list says about a provider's models to them.
async fn apply_list(tx: &mut PgConnection, id: Uuid, kind: Kind, base_url: &str) -> Result<()> {
    type Row = (Json<HashMap<String, Price>>, Json<HashMap<String, i64>>);
    let listed: Option<Row> = sqlx::query_as("select prices, contexts from price_list where provider = $1")
        .bind(list_name(kind, base_url))
        .fetch_optional(&mut *tx)
        .await?;
    let (prices, contexts) = listed.map(|(p, c)| (p.0, c.0)).unwrap_or_default();
    let models: Vec<(String, Option<Json<Price>>, Option<i64>)> =
        sqlx::query_as("select model, catalog_price, catalog_context from provider_models where provider_id = $1")
            .bind(id)
            .fetch_all(&mut *tx)
            .await?;
    let (mut names, mut values, mut sizes) = (Vec::new(), Vec::new(), Vec::new());
    for (model, old, old_size) in models {
        // Gemini lists its models as `models/name`.
        let name = model.strip_prefix("models/").unwrap_or(&model);
        let (new, size) = (prices.get(name), contexts.get(name).copied());
        if old.as_ref().map(|p| &p.0) != new || old_size != size {
            sizes.push(size);
            values.push(new.map(|p| Json(p.clone())));
            names.push(model);
        }
    }
    // Even an update of nothing would make every node reload.
    if !names.is_empty() {
        let q = "update provider_models m set catalog_price = t.price, catalog_context = t.context
                 from unnest($2::text[], $3::jsonb[], $4::bigint[]) as t (model, price, context)
                 where m.provider_id = $1 and m.model = t.model";
        sqlx::query(q).bind(id).bind(names).bind(values).bind(sizes).execute(&mut *tx).await?;
    }
    Ok(())
}

/// Reads LiteLLM's format one model at a time, as the whole file would take a lot of memory.
fn read_list(body: &[u8]) -> Result<PriceList> {
    struct Reader;
    impl<'de> de::Visitor<'de> for Reader {
        type Value = PriceList;

        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a map of models")
        }

        fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<PriceList, A::Error> {
            let mut out = PriceList::new();
            while let Some((name, m)) = map.next_entry::<String, Value>()? {
                // Bifrost's copy names it differently.
                let provider = m["litellm_provider"].as_str().or(m["provider"].as_str()).unwrap_or_default();
                let provider = if provider == "text-completion-openai" { "openai" } else { provider };
                let text = matches!(m["mode"].as_str(), Some("chat" | "responses" | "completion" | "embedding"));
                if !text || !HOSTS.iter().any(|(_, known)| *known == provider) {
                    continue;
                }
                let model = name.strip_prefix(provider).and_then(|n| n.strip_prefix('/')).unwrap_or(&name);
                if let Some(price) = list_price(&m) {
                    out.entry(provider.into()).or_default().prices.insert(model.into(), price);
                }
                if let Some(size) = context(&m) {
                    out.entry(provider.into()).or_default().contexts.insert(model.into(), size);
                }
            }
            Ok(out)
        }
    }
    let mut json = serde_json::Deserializer::from_slice(body);
    json.deserialize_map(Reader).context("the price list has an unknown format")
}

fn list_price(m: &Value) -> Option<Price> {
    let price = |suffix: &str, base: Option<&Price>| {
        let n = |k: &str| m[format!("{k}{suffix}")].as_f64().map(per_million);
        Some(Price {
            input: n("input_cost_per_token")?,
            output: n("output_cost_per_token").or(base.map(|b| b.output)).unwrap_or(0.0),
            cache_read: n("cache_read_input_token_cost").or(base.and_then(|b| b.cache_read)),
            cache_write: n("cache_creation_input_token_cost").or(base.and_then(|b| b.cache_write)),
            cache_write_1h: n("cache_creation_input_token_cost_above_1hr").or(base.and_then(|b| b.cache_write_1h)),
            long: None,
        })
    };
    let mut p = price("", None)?;
    let sizes = m
        .as_object()?
        .keys()
        .filter_map(|k| k.strip_prefix("input_cost_per_token_above_")?.strip_suffix("k_tokens")?.parse::<u64>().ok());
    if let Some(size) = sizes.min() {
        p.long = price(&format!("_above_{size}k_tokens"), Some(&p)).map(|l| l.long_above(size * 1000));
    }
    p.usable()
}

/// How many tokens a model can read, under any of the names lists use for it.
fn context(m: &Value) -> Option<i64> {
    let names = ["context_length", "context_window", "max_model_len", "max_input_tokens", "max_context_length"];
    let own = names.iter().find_map(|k| m[k].as_i64());
    own.or(m["metadata"]["context_length"].as_i64()).filter(|n| *n > 0)
}

// ---- A provider's own list ----

fn per_million(per_token: f64) -> f64 {
    (per_token * 1e12).round() / 1e6
}

/// A price from a provider's model list, in any of the formats we know.
fn own_price(m: &Value) -> Option<Price> {
    // DeepInfra: numbers, per million.
    let d = &m["metadata"]["pricing"];
    if let Some(input) = d["input_tokens"].as_f64() {
        let output = d["output_tokens"].as_f64().unwrap_or(0.0);
        return Price { input, output, cache_read: d["cache_read_tokens"].as_f64(), ..Default::default() }.usable();
    }
    let p = &m["pricing"];
    let number = |v: &Value| match v {
        // OpenRouter: text, per token.
        Value::String(s) => s.parse().ok().map(per_million),
        // Novita: an object with text, per million.
        v => v["price_per_m_decimal"].as_str()?.parse().ok(),
    };
    let price = |p: &Value, base: Option<&Price>| {
        Some(Price {
            input: number(&p["prompt"]).or(base.map(|b| b.input))?,
            output: number(&p["completion"]).or(base.map(|b| b.output))?,
            cache_read: number(&p["input_cache_read"]).or(base.and_then(|b| b.cache_read)),
            cache_write: number(&p["input_cache_write"]).or(base.and_then(|b| b.cache_write)),
            cache_write_1h: number(&p["input_cache_write_1h"]).or(base.and_then(|b| b.cache_write_1h)),
            long: None,
        })
    };
    let mut out = price(p, None)?;
    // Others depend on the time of day, which we leave to the cost OpenRouter reports.
    let long = p["overrides"].as_array().into_iter().flatten();
    let long = long.filter_map(|o| Some((o["min_prompt_tokens"].as_u64()?, o))).min_by_key(|(size, _)| *size);
    if let Some((size, o)) = long {
        out.long = price(o, Some(&out)).map(|l| l.long_above(size));
    }
    out.usable()
}

/// Replaces the stored model list with the provider's own. Errors are worded for the UI.
/// `automatic` is for when nobody is looking, and mistrusts an empty list.
pub async fn sync(state: &AppState, id: Uuid, automatic: bool) -> Result<()> {
    let (base, kind): (String, String) =
        sqlx::query_as("select base_url, kind from providers where id = $1").bind(id).fetch_one(&state.db).await?;
    let kind = Kind::parse(&kind).context("unknown provider type")?;
    let key: Option<(Uuid, Vec<u8>)> =
        sqlx::query_as("select id, key_enc from provider_keys where provider_id = $1 order by created_at, id limit 1")
            .bind(id)
            .fetch_optional(&state.db)
            .await?;
    let mut url = format!("{base}/models");
    if kind == Kind::Anthropic {
        url += "?limit=1000";
    }
    let mut req = state.http.get(url).timeout(Duration::from_secs(15));
    // Not for the others: OpenRouter answers this header with a short list in Anthropic's format.
    if kind == Kind::Anthropic {
        req = req.header("anthropic-version", "2023-06-01");
    }
    if let Some((key_id, sealed)) = key {
        let (name, value) = kind.credential(&state.vault.unseal(&sealed, key_id.as_bytes())?)?;
        req = req.header(name, value);
    }
    let res = req.send().await.map_err(|e| {
        tracing::warn!("model list request failed: {:#}", anyhow::Error::from(e));
        anyhow::anyhow!("Could not reach the provider to list its models. Check the URL")
    })?;
    match res.status() {
        s if s.is_success() => {}
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => anyhow::bail!("The provider rejected the API key"),
        s => anyhow::bail!("The provider did not return a model list (HTTP {})", s.as_u16()),
    }
    let body = body(res, 16).await?;
    #[derive(Deserialize)]
    struct List {
        data: Vec<Value>,
    }
    let list: List =
        serde_json::from_slice(&body).context("The provider returned a model list in an unknown format")?;
    let (mut models, mut prices, mut contexts) = (Vec::new(), Vec::new(), Vec::new());
    for m in &list.data {
        let name = m["id"].as_str().context("The provider returned a model list in an unknown format")?;
        models.push(name.to_owned());
        prices.push(own_price(m).map(Json));
        contexts.push(context(m));
    }
    let mut tx = state.db.begin().await?;
    if automatic && models.is_empty() {
        let had: bool =
            sqlx::query_scalar("select exists(select 1 from provider_models where provider_id = $1 and listed)")
                .bind(id)
                .fetch_one(&mut *tx)
                .await?;
        ensure!(!had, "it suddenly lists no models, so the old ones were kept");
    }
    sqlx::query("delete from provider_models where provider_id = $1 and custom_price is null and model <> all($2)")
        .bind(id)
        .bind(&models)
        .execute(&mut *tx)
        .await?;
    sqlx::query("update provider_models set listed = false where provider_id = $1 and model <> all($2)")
        .bind(id)
        .bind(&models)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "insert into provider_models (provider_id, model, list_price, context)
         select distinct on (m) $1, m, p, c from unnest($2::text[], $3::jsonb[], $4::bigint[]) as t (m, p, c)
         on conflict (provider_id, model)
         do update set listed = true, list_price = excluded.list_price, context = excluded.context",
    )
    .bind(id)
    .bind(&models)
    .bind(&prices)
    .bind(&contexts)
    .execute(&mut *tx)
    .await?;
    apply_list(&mut tx, id, kind, &base).await?;
    sqlx::query(
        "insert into refreshes (what, due_at) values ($1, now() + interval '1 day')
         on conflict (what) do update set due_at = excluded.due_at",
    )
    .bind(id.to_string())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_the_price_list() {
        let list = json!({
            "sample_spec": { "litellm_provider": "one of these", "mode": "chat", "input_cost_per_token": 0 },
            "gpt": { "litellm_provider": "openai", "mode": "chat", "input_cost_per_token": 2.5e-6, "output_cost_per_token": 1e-5,
                "cache_read_input_token_cost": 1.25e-6, "max_input_tokens": 400000, "input_cost_per_token_above_272k_tokens": 5e-6,
                "input_cost_per_token_above_272k_tokens_priority": 9e-6, "input_cost_per_token_above_500k_tokens": 7e-6 },
            "groq/meta/llama": { "provider": "groq", "mode": "chat", "input_cost_per_token": 5.9e-7, "output_cost_per_token": 7.9e-7 },
            "groq/voice": { "provider": "groq", "mode": "audio_speech", "input_cost_per_token": 1 },
            "azure/gpt": { "litellm_provider": "azure", "mode": "chat", "input_cost_per_token": 1 },
            "free-form": { "litellm_provider": "openai", "mode": "chat" },
        });
        let list = read_list(list.to_string().as_bytes()).unwrap();
        assert_eq!((list.len(), list["openai"].prices.len(), list["groq"].prices.len()), (2, 1, 1));
        assert_eq!((list["openai"].contexts["gpt"], list["groq"].contexts.len()), (400_000, 0));
        let gpt = &list["openai"].prices["gpt"];
        assert_eq!((gpt.input, gpt.output, gpt.cache_read), (2.5, 10.0, Some(1.25)));
        let long = gpt.long.as_ref().unwrap();
        // What the long price does not mention stays as it was.
        assert_eq!((long.above, long.price.input, long.price.output), (272_000, 5.0, 10.0));
        assert_eq!(list["groq"].prices["meta/llama"].input, 0.59);
        assert!(read_list(b"[]").is_err() && read_list(b"<html>").is_err());
    }

    #[test]
    fn reads_what_providers_publish() {
        let openrouter = json!({ "pricing": { "prompt": "0.000004", "completion": "0.00002", "input_cache_read": "0.0000002",
            "overrides": [
                { "utc_start": 0, "utc_end": 100, "prompt": "0.1" },
                { "min_prompt_tokens": 272000, "prompt": "0.000008", "input_cache_read": "0.0000004" },
            ] } });
        let p = own_price(&openrouter).unwrap();
        let long = p.long.as_ref().unwrap();
        assert_eq!((p.input, p.output, p.cache_read), (4.0, 20.0, Some(0.2)));
        assert_eq!(
            (long.above, long.price.input, long.price.output, long.price.cache_read),
            (272_000, 8.0, 20.0, Some(0.4))
        );
        let deepinfra = json!({ "metadata": { "pricing": { "input_tokens": 0.1, "output_tokens": 0.32, "cache_read_tokens": 0.05 } } });
        let p = own_price(&deepinfra).unwrap();
        assert_eq!((p.input, p.output, p.cache_read), (0.1, 0.32, Some(0.05)));
        let novita = json!({ "pricing": { "prompt": { "price_per_m": 3000, "price_per_m_decimal": "0.3" }, "completion": { "price_per_m_decimal": "1.2" } } });
        let p = own_price(&novita).unwrap();
        assert_eq!((p.input, p.output, p.cache_read), (0.3, 1.2, None));
        for none in [
            json!({}),
            json!({ "pricing": { "prompt": "-1", "completion": "-1" } }),
            json!({ "metadata": null, "pricing": { "input": 3 } }),
        ] {
            assert_eq!(own_price(&none), None);
        }
    }

    #[test]
    fn finds_custom_endpoints_in_the_list() {
        assert_eq!(list_name(Kind::Custom, "https://api.groq.com/openai/v1"), Some("groq"));
        assert_eq!(list_name(Kind::Custom, "http://10.0.0.5:11434/v1"), None);
        assert_eq!(list_name(Kind::Custom, "https://api.groq.com.example.com/v1"), None);
        assert_eq!(list_name(Kind::OpenRouter, "https://openrouter.ai/api/v1"), None);
    }
}
