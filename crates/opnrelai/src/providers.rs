//! The types of provider we know, and where each differs from plain OpenAI.
use crate::snapshot::Api;
use anyhow::Result;
use bytes::Bytes;
use http::{HeaderName, HeaderValue, StatusCode, header};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    OpenAi,
    Anthropic,
    Gemini,
    Azure,
    Bedrock,
    OpenRouter,
    Groq,
    Mistral,
    DeepSeek,
    XAi,
    Together,
    Fireworks,
    DeepInfra,
    Cerebras,
    Ollama,
    Custom,
}

/// Our name for the type, its address if everyone has the same, and LiteLLM's name for it in the price list.
type About = (Kind, &'static str, Option<&'static str>, Option<&'static str>);

const KINDS: &[About] = &[
    (Kind::OpenAi, "openai", Some("https://api.openai.com/v1"), Some("openai")),
    (Kind::Anthropic, "anthropic", Some("https://api.anthropic.com/v1"), Some("anthropic")),
    (Kind::Gemini, "gemini", Some("https://generativelanguage.googleapis.com/v1beta/openai"), Some("gemini")),
    (Kind::Azure, "azure", None, Some("azure")),
    (Kind::Bedrock, "bedrock", None, Some("bedrock_mantle")),
    // Publishes its own prices.
    (Kind::OpenRouter, "openrouter", Some("https://openrouter.ai/api/v1"), None),
    (Kind::Groq, "groq", Some("https://api.groq.com/openai/v1"), Some("groq")),
    (Kind::Mistral, "mistral", Some("https://api.mistral.ai/v1"), Some("mistral")),
    (Kind::DeepSeek, "deepseek", Some("https://api.deepseek.com/v1"), Some("deepseek")),
    (Kind::XAi, "xai", Some("https://api.x.ai/v1"), Some("xai")),
    (Kind::Together, "together", Some("https://api.together.ai/v1"), Some("together_ai")),
    (Kind::Fireworks, "fireworks", Some("https://api.fireworks.ai/inference/v1"), Some("fireworks_ai")),
    (Kind::DeepInfra, "deepinfra", Some("https://api.deepinfra.com/v1/openai"), Some("deepinfra")),
    (Kind::Cerebras, "cerebras", Some("https://api.cerebras.ai/v1"), Some("cerebras")),
    (Kind::Ollama, "ollama", None, None),
    (Kind::Custom, "custom", None, None),
];

/// What Google documents for calls that came from another model. The real signature is gone by then.
const NO_SIGNATURE: &str = "skip_thought_signature_validator";

impl Kind {
    fn about(self) -> &'static About {
        KINDS.iter().find(|a| a.0 == self).expect("every type is in the table")
    }

    pub fn all() -> impl Iterator<Item = Self> {
        KINDS.iter().map(|a| a.0)
    }

    pub fn parse(s: &str) -> Option<Self> {
        KINDS.iter().find(|a| a.1 == s).map(|a| a.0)
    }

    pub fn default_url(self) -> Option<&'static str> {
        self.about().2
    }

    pub fn list_name(self) -> Option<&'static str> {
        self.about().3
    }

    /// Completes an address the way its owner shows it, which is often without the path.
    pub fn tidy_url(self, url: String) -> String {
        let Ok(mut parsed) = reqwest::Url::parse(&url) else { return url };
        match self {
            Self::Azure => parsed.set_path("/openai/v1"),
            Self::Ollama | Self::Bedrock if parsed.path() == "/" => parsed.set_path("/v1"),
            _ => return url,
        }
        parsed.into()
    }

    /// Whether the provider runs this model behind Anthropic's API and not OpenAI's.
    pub fn is_claude(self, model: &str) -> bool {
        match self {
            Self::Anthropic => true,
            Self::Bedrock => model.starts_with("anthropic."),
            // Deployments are named after their model unless someone changes that.
            Self::Azure => model.starts_with("claude"),
            _ => false,
        }
    }

    /// Which of the provider's endpoints answers a request made to ours. None if nothing can.
    pub fn serves(self, model: &str, api: Api) -> Option<Api> {
        match (self, api) {
            (_, Api::Chat) if self.is_claude(model) => Some(Api::Messages),
            (_, a) if self.is_claude(model) => a.is_anthropic().then_some(a),
            (Self::OpenRouter, Api::Messages) => Some(Api::Messages),
            (_, Api::Messages) => Some(Api::Chat),
            (_, Api::CountTokens) => None,
            (_, a) => Some(a),
        }
    }

    /// Where the model's endpoints are. Bedrock and Azure keep them in more than one place.
    pub fn base_for(self, base_url: &str, model: &str) -> String {
        let root = || base_url.trim_end_matches("/v1").trim_end_matches("/openai");
        match self {
            Self::Bedrock if self.is_claude(model) => format!("{}/anthropic/v1", root()),
            Self::Bedrock => {
                let newer = model.starts_with("openai.") && !model.starts_with("openai.gpt-oss");
                let newer = newer || model.starts_with("xai.") || model.starts_with("google.gemma-4");
                format!("{}{}/v1", root(), if newer { "/openai" } else { "" })
            }
            Self::Azure if self.is_claude(model) => {
                let root = root().replacen(".openai.azure.com", ".services.ai.azure.com", 1);
                format!("{root}/anthropic/v1")
            }
            _ => base_url.into(),
        }
    }

    /// The header a provider key goes in, and its value.
    pub fn credential(self, model: &str, key: &[u8]) -> Result<(HeaderName, HeaderValue)> {
        let (name, mut value) = match self {
            Self::Anthropic => (HeaderName::from_static("x-api-key"), HeaderValue::from_bytes(key)?),
            Self::Azure if self.is_claude(model) => {
                (HeaderName::from_static("x-api-key"), HeaderValue::from_bytes(key)?)
            }
            _ => (header::AUTHORIZATION, HeaderValue::from_bytes(&[b"Bearer ", key].concat())?),
        };
        value.set_sensitive(true);
        Ok((name, value))
    }

    /// Whether an error means the key is no good.
    pub fn refused_key(self, status: StatusCode, said: &str) -> bool {
        // Google calls it a bad request.
        matches!(status.as_u16(), 401 | 403)
            || (self == Self::Gemini && status == 400 && said.to_ascii_lowercase().contains("api key"))
    }

    /// Changes what the provider would refuse in a chat request, and leaves all others alone.
    pub fn fit(self, body: Bytes) -> Bytes {
        let has = |field: &str| body.windows(field.len()).any(|w| w == field.as_bytes());
        let affected = match self {
            Self::Mistral => has("\"stream_options\"") || has("\"max_completion_tokens\""),
            Self::Gemini => has("\"tool_calls\""),
            _ => false,
        };
        if !affected {
            return body;
        }
        let Ok(mut req) = serde_json::from_slice::<Value>(&body) else { return body };
        let Some(fields) = req.as_object_mut() else { return body };
        if self == Self::Mistral {
            // It refuses fields it does not know, and always reports usage.
            fields.shift_remove("stream_options");
            if let Some(n) = fields.shift_remove("max_completion_tokens") {
                fields.entry("max_tokens").or_insert(n);
            }
        } else {
            for m in fields.get_mut("messages").and_then(Value::as_array_mut).into_iter().flatten() {
                // It wants the first call of each message signed.
                let call = m.get_mut("tool_calls").and_then(|c| c.get_mut(0)).and_then(Value::as_object_mut);
                if let Some(call) = call
                    && call.get("extra_content").is_none_or(Value::is_null)
                {
                    call.insert("extra_content".into(), json!({ "google": { "thought_signature": NO_SIGNATURE } }));
                }
            }
        }
        req.to_string().into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_each_models_endpoint() {
        let aws = |m| Kind::Bedrock.base_for("https://bedrock-mantle.us-east-1.api.aws/v1", m);
        assert_eq!(aws("anthropic.claude-opus-5"), "https://bedrock-mantle.us-east-1.api.aws/anthropic/v1");
        assert_eq!(aws("openai.gpt-6-astra"), "https://bedrock-mantle.us-east-1.api.aws/openai/v1");
        assert_eq!(aws("openai.gpt-oss-120b"), "https://bedrock-mantle.us-east-1.api.aws/v1");
        assert_eq!(aws("qwen.qwen3-32b"), "https://bedrock-mantle.us-east-1.api.aws/v1");
        let url = Kind::Azure.tidy_url("https://me.openai.azure.com/".into());
        assert_eq!(url, "https://me.openai.azure.com/openai/v1");
        assert_eq!(Kind::Azure.base_for(&url, "gpt-6-astra"), url);
        assert_eq!(Kind::Azure.base_for(&url, "claude-opus-5"), "https://me.services.ai.azure.com/anthropic/v1");
        assert_eq!(Kind::Azure.credential("gpt", b"k").unwrap().1, "Bearer k");
        assert_eq!(Kind::Azure.credential("claude-opus-5", b"k").unwrap().0, "x-api-key");
        assert_eq!(Kind::Ollama.tidy_url("http://10.0.0.5:11434".into()), "http://10.0.0.5:11434/v1");
        assert_eq!(Kind::Custom.tidy_url("http://10.0.0.5:8000".into()), "http://10.0.0.5:8000");
    }

    #[test]
    fn changes_only_what_would_be_refused() {
        let plain = Bytes::from_static(br#"{ "model":"m",  "messages":[] }"#);
        assert_eq!(Kind::Mistral.fit(plain.clone()), plain);
        assert_eq!(Kind::Gemini.fit(plain.clone()), plain);
        let limits = Bytes::from_static(br#"{"stream_options":{},"max_completion_tokens":5,"temperature":0.10}"#);
        assert_eq!(Kind::Groq.fit(limits.clone()), limits);
        assert_eq!(&Kind::Mistral.fit(limits)[..], br#"{"temperature":0.10,"max_tokens":5}"#);
        let calls = json!({ "messages": [{ "tool_calls": [{ "id": "a" }, { "id": "b" }] },
            { "tool_calls": [{ "id": "c", "extra_content": { "google": 1 } }] }] });
        let out: Value = serde_json::from_slice(&Kind::Gemini.fit(calls.to_string().into())).unwrap();
        let signed = |m: usize, c: usize| &out["messages"][m]["tool_calls"][c]["extra_content"]["google"];
        assert_eq!(signed(0, 0)["thought_signature"], NO_SIGNATURE);
        assert!(signed(0, 1).is_null() && signed(1, 0) == 1);
    }
}
