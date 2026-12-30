//! Everything that can be set from the outside, read and checked once.

use std::{fmt, net::SocketAddr, path::PathBuf, str::FromStr};

use crate::adapters::Address;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub database_url: Secret,
    pub listen: SocketAddr,
    /// Names that this answers to. Anything else is another site in disguise.
    pub allowed_hosts: Vec<String>,
    pub ollama_url: Address,
    /// Claude, or whoever speaks the Messages API.
    pub anthropic: Option<Remote>,
    /// Whoever speaks the Chat Completions API: llama.cpp, vLLM, LM Studio, and
    /// `OpenAI` itself.
    pub openai: Option<Remote>,
    /// The model of Ollama that judges what is said. Without it, the guardrails
    /// only look after what the agent does.
    pub guard_model: String,
    /// The model of Ollama that turns texts into vectors, to compare what they
    /// mean.
    pub embedding_model: String,
    /// The model of Ollama that leaves out of a search what only looks like it.
    pub reranking_model: String,
    pub runner_url: Address,
    pub runner_token: Secret,
    /// Without it, Astor neither listens nor speaks.
    pub speech_url: Option<Address>,
    /// Without it, Astor has no internet.
    pub browser_url: Option<Address>,
    /// Without it, Astor paints no pictures.
    pub painter_url: Option<Address>,
    /// More languages in which Astor can learn about its user.
    pub lexicon_dir: Option<PathBuf>,
    pub log_format: LogFormat,
}

/// A provider that is there only for those who ask for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    /// Where it is, if not at its usual address.
    pub url: Option<Address>,
    pub key: Option<Secret>,
}

impl Remote {
    /// Nothing leaves this computer when the provider is on it.
    pub fn is_elsewhere(&self) -> bool {
        !self.url.as_ref().is_some_and(Address::is_on_this_computer)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LogFormat {
    #[default]
    Text,
    Json,
}

impl FromStr for LogFormat {
    type Err = &'static str;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        match name {
            "text" => Ok(Self::Text),
            "json" => Ok(Self::Json),
            _ => Err("expected text or json"),
        }
    }
}

/// Never shows up in a log.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn reveal(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[secret]")
    }
}

/// Everything that is wrong, so that it can be fixed in one go.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("the configuration is not valid:\n  {}", .0.join("\n  "))]
pub struct ConfigError(Vec<String>);

impl Config {
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::read(|name| std::env::var(name).ok())
    }

    fn read(get: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        // Docker Compose passes what is not set as an empty text.
        let get = |name: &str| get(name).map(|value| value.trim().to_owned()).filter(|value| !value.is_empty());
        let mut wrong = Vec::new();
        let database_url = secret("DATABASE_URL", get("DATABASE_URL"), &mut wrong);
        let runner_token = secret("RUNNER_TOKEN", get("RUNNER_TOKEN"), &mut wrong);
        let listen = parse("LISTEN", get("LISTEN").as_deref().unwrap_or("127.0.0.1:8780"), &mut wrong);
        let ollama_url =
            parse("OLLAMA_URL", get("OLLAMA_URL").as_deref().unwrap_or("http://127.0.0.1:11434"), &mut wrong);
        let runner_url =
            parse("RUNNER_URL", get("RUNNER_URL").as_deref().unwrap_or("http://127.0.0.1:8790"), &mut wrong);
        let speech_url = get("SPEECH_URL").and_then(|value| parse("SPEECH_URL", &value, &mut wrong));
        let browser_url = get("BROWSER_URL").and_then(|value| parse("BROWSER_URL", &value, &mut wrong));
        let painter_url = get("PAINTER_URL").and_then(|value| parse("PAINTER_URL", &value, &mut wrong));
        let mut remote = |name: &str| {
            let (url, key) = (format!("{name}_BASE_URL"), get(&format!("{name}_API_KEY")).map(Secret));
            let url = get(&url).and_then(|value| parse(&url, &value, &mut wrong));
            (url.is_some() || key.is_some()).then_some(Remote { url, key })
        };
        let (anthropic, openai) = (remote("ANTHROPIC"), remote("OPENAI"));
        let log_format = parse("LOG_FORMAT", get("LOG_FORMAT").as_deref().unwrap_or("text"), &mut wrong);
        let hosts = get("ALLOWED_HOSTS").unwrap_or_else(|| "localhost,127.0.0.1,[::1]".to_owned());

        match (database_url, listen, ollama_url, runner_url, runner_token, log_format) {
            (
                Some(database_url),
                Some(listen),
                Some(ollama_url),
                Some(runner_url),
                Some(runner_token),
                Some(log_format),
            ) if wrong.is_empty() => Ok(Self {
                database_url,
                listen,
                allowed_hosts: hosts.split(',').map(str::to_owned).collect(),
                ollama_url,
                anthropic,
                openai,
                guard_model: get("GUARD_MODEL").unwrap_or_else(|| "qwen3guard-gen:0.6b".to_owned()),
                embedding_model: get("EMBEDDING_MODEL").unwrap_or_else(|| "qwen3-embedding:0.6b".to_owned()),
                reranking_model: get("RERANKING_MODEL").unwrap_or_else(|| "qwen3-reranker:0.6b".to_owned()),
                runner_url,
                runner_token,
                speech_url,
                browser_url,
                painter_url,
                lexicon_dir: get("LEXICON_DIR").map(PathBuf::from),
                log_format,
            }),
            _ => Err(ConfigError(wrong)),
        }
    }
}

fn secret(name: &str, value: Option<String>, wrong: &mut Vec<String>) -> Option<Secret> {
    if value.is_none() {
        wrong.push(format!("{name} is not set"));
    }
    value.map(Secret)
}

fn parse<T: FromStr<Err: fmt::Display>>(name: &str, value: &str, wrong: &mut Vec<String>) -> Option<T> {
    value.parse().map_err(|error| wrong.push(format!("{name} is \"{value}\": {error}"))).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(pairs: &[(&str, &str)]) -> Result<Config, ConfigError> {
        Config::read(|name| pairs.iter().find(|(key, _)| *key == name).map(|(_, value)| (*value).to_owned()))
    }

    #[test]
    fn only_what_has_no_sensible_default_is_required() {
        let config = read(&[("DATABASE_URL", "postgres://db"), ("RUNNER_TOKEN", "t"), ("SPEECH_URL", "")]).unwrap();
        assert_eq!(config.listen.to_string(), "127.0.0.1:8780");
        assert_eq!((config.speech_url, config.browser_url, config.painter_url), (None, None, None));
        assert_eq!(config.log_format, LogFormat::Text);
        assert_eq!(config.runner_url, Address::Http("http://127.0.0.1:8790".to_owned()));
        assert_eq!(config.allowed_hosts.len(), 3);
        assert_eq!((config.anthropic, config.openai), (None, None));
        assert_eq!((&*config.guard_model, &*config.embedding_model), ("qwen3guard-gen:0.6b", "qwen3-embedding:0.6b"));
        assert_eq!(config.reranking_model, "qwen3-reranker:0.6b");
    }

    #[test]
    fn a_provider_is_there_only_when_it_is_asked_for() {
        let with = |pairs: &[(&'static str, &'static str)]| {
            read(&[&[("DATABASE_URL", "postgres://db"), ("RUNNER_TOKEN", "t")], pairs].concat()).unwrap()
        };
        let claude = with(&[("ANTHROPIC_API_KEY", "sk"), ("OPENAI_BASE_URL", "")]);
        let expected = Remote { url: None, key: Some(Secret::new("sk")) };
        assert!(expected.is_elsewhere());
        assert_eq!((claude.anthropic, claude.openai), (Some(expected), None));
        let elsewhere = |url| with(&[("OPENAI_BASE_URL", url)]).openai.unwrap().is_elsewhere();
        assert!(!elsewhere("http://127.0.0.1:8080") && !elsewhere("unix:/run/llama.sock"));
        assert!(elsewhere("https://api.openai.com") && elsewhere("http://gpu.example.com:8000"));
    }

    #[test]
    fn every_mistake_is_reported_at_once() {
        let mistakes = [
            ("DATABASE_URL", "x"),
            ("LISTEN", "8780"),
            ("OLLAMA_URL", "127.0.0.1:11434"),
            ("SPEECH_URL", "unix:speech.sock"),
            ("BROWSER_URL", "browser"),
            ("LOG_FORMAT", "xml"),
        ];
        let error = read(&mistakes).unwrap_err().to_string();
        for mistake in [
            "RUNNER_TOKEN is not set",
            "LISTEN is \"8780\"",
            "OLLAMA_URL is \"127.0.0.1:11434\": expected http://host:port, https://host, or unix:/path",
            "SPEECH_URL is \"unix:speech.sock\"",
            "BROWSER_URL is \"browser\"",
            "LOG_FORMAT is \"xml\": expected text or json",
        ] {
            assert!(error.contains(mistake), "{error}");
        }
    }

    #[test]
    fn secrets_stay_out_of_the_log() {
        let config = read(&[("DATABASE_URL", "postgres://astor:pass@db"), ("RUNNER_TOKEN", "t0ken")]).unwrap();
        let logged = format!("{config:?}");
        assert!(!logged.contains("pass") && !logged.contains("t0ken"), "{logged}");
    }
}
