//! What a request to a model may take, the connection test, and the host's
//! failures in the words of [`super::i18n`]. Ported from
//! `src/translation/provider.rs`; the endpoint, the key and the reading of
//! the reply are the host's.

use std::time::Duration;

use parlo_plugin_types::{Error, code};

use super::{Config, Limit, Model, NO_PROVIDER, RATE_LIMITED, STOPPED, Usage};

/// The chosen provider's failures, in the words of Settings > Providers.
pub const UNKNOWN: &str = "This provider was removed. Choose another in Settings.";
pub const NO_KEY: &str = "No API key is saved for this provider. Add it in Settings > Providers.";
pub const KEY_ELSEWHERE: &str = "The provider's endpoint changed after its API key was saved. Enter the key again in Settings > Providers.";
pub const LOCKED: &str = "Could not read the OS keyring. Unlock it and try again.";

/// How long a translation may take.
const TIMEOUT: Duration = Duration::from_secs(45);
/// How long a one-word answer may take.
const WORD_TIMEOUT: Duration = Duration::from_secs(10);
/// Room for a one-word answer, with some to spare for a model that
/// reasons anyway.
const WORD_TOKENS: u32 = 32;
/// Room for the translation model's answer to the connection test, as for
/// a short message.
const TEST_TOKENS: u32 = 256;

impl Limit {
    pub fn max_tokens(self) -> u32 {
        match self {
            Limit::Word => WORD_TOKENS,
            Limit::Text(tokens) => tokens,
        }
    }

    pub fn timeout(self) -> Duration {
        match self {
            Limit::Word => WORD_TIMEOUT,
            Limit::Text(_) => TIMEOUT,
        }
    }

    /// Whether the model may reason first: a one-word answer needs none, and
    /// it would spend the few tokens it has.
    pub fn reasons(self) -> bool {
        self != Limit::Word
    }
}

/// The provider to ask, or why there is none.
pub fn resolve(config: &Config) -> Result<&str, String> {
    config
        .provider
        .as_deref()
        .ok_or_else(|| NO_PROVIDER.to_owned())
}

/// A failure of the host's as an error of this feature. Those of `llm` that
/// are not here already come in the words of [`super::i18n`].
pub fn llm_error(error: &Error) -> String {
    match error.code.as_str() {
        code::PROVIDER_UNKNOWN => UNKNOWN,
        code::NO_KEY => NO_KEY,
        code::KEY_OTHER_ORIGIN => KEY_ELSEWHERE,
        code::KEYRING_UNAVAILABLE => LOCKED,
        code::RATE_LIMITED => RATE_LIMITED,
        code::CANCELLED => STOPPED,
        _ => &error.message,
    }
    .to_owned()
}

/// "Test connection": one short question to each model, asked the way the
/// pipeline asks it: one word of the classifier, a short text of the
/// translation model.
pub async fn test(model: &impl Model, config: &Config) -> (Result<(), String>, Usage) {
    let mut usage = Usage::default();
    for (name, limit) in [
        (&config.classifier, Limit::Word),
        (&config.model, Limit::Text(TEST_TOKENS)),
    ] {
        match model
            .ask(name, "Answer with the word OK.", "OK?", limit)
            .await
        {
            Ok(reply) => {
                usage.calls += 1;
                usage.tokens += reply.tokens;
            }
            Err(error) => return (Err(format!("{name}: {error}")), usage),
        }
    }
    (Ok(()), usage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Reply;
    use crate::tests::now;

    #[test]
    fn without_a_provider_nothing_is_asked() {
        let mut settings = crate::Settings::default();
        assert_eq!(resolve(&settings.config()), Err(NO_PROVIDER.to_owned()));
        settings.provider = Some("work".into());
        assert_eq!(resolve(&settings.config()), Ok("work"));
    }

    #[test]
    fn each_failure_of_the_provider_says_what_to_do() {
        let said = |code: &str| llm_error(&Error::new(code, "from the host"));
        assert_eq!(said("provider-unknown"), UNKNOWN);
        assert_eq!(said("no-key"), NO_KEY);
        assert_eq!(said("key-other-origin"), KEY_ELSEWHERE);
        assert_eq!(said("keyring-unavailable"), LOCKED);
        // The words the queue looks for to pause.
        assert_eq!(said("rate-limited"), RATE_LIMITED);
        assert_eq!(said("offline"), "from the host");
        assert_eq!(said("added-later"), "from the host");
    }

    struct Fails;

    impl Model for Fails {
        async fn ask(&self, model: &str, _: &str, _: &str, limit: Limit) -> Result<Reply, String> {
            // Only the classifier is asked for one word, without reasoning.
            assert_eq!(!limit.reasons(), model == "classifier", "{model}");
            if model == "bad" {
                Err("HTTP 404".into())
            } else {
                Ok(Reply {
                    text: "OK".into(),
                    tokens: 2,
                })
            }
        }
    }

    #[test]
    fn the_connection_test_names_the_model_that_failed() {
        let mut config = Config {
            provider: None,
            classifier: "classifier".into(),
            model: "bad".into(),
        };
        let (result, usage) = now(test(&Fails, &config));
        assert_eq!(result, Err("bad: HTTP 404".to_owned()));
        assert_eq!(usage.calls, 1);
        config.model = "translator".into();
        assert_eq!(now(test(&Fails, &config)).0, Ok(()));
    }
}
