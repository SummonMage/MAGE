//! Rates are never inferred from a model name, another profile or the workspace.

use super::Usage;
use std::{collections::BTreeMap, ffi::OsString};

#[derive(Clone, Copy)]
pub(super) struct Estimate {
    input: f64,
    cached_input: f64,
    output: f64,
    usd: f64,
}

impl Estimate {
    pub(super) fn parse(
        name: &str,
        raw: Option<OsString>,
        model: &str,
    ) -> Result<Option<Self>, String> {
        let Some(raw) = raw else {
            return Ok(None);
        };
        let invalid = || {
            format!(
                "Set {name} to a JSON model map with nonnegative input, output and optional cached_input rates in USD per million tokens."
            )
        };
        let map: BTreeMap<String, BTreeMap<String, f64>> =
            serde_json::from_str(raw.to_str().ok_or_else(invalid)?).map_err(|_| invalid())?;
        let mut selected = None;
        for (id, mut fields) in map {
            let input = fields.remove("input").ok_or_else(invalid)?;
            let output = fields.remove("output").ok_or_else(invalid)?;
            let cached_input = fields.remove("cached_input").unwrap_or(input);
            if !fields.is_empty()
                || ![input, cached_input, output]
                    .iter()
                    .all(|n| n.is_finite() && *n >= 0.0)
            {
                return Err(invalid());
            }
            if id == model {
                selected = Some(Self {
                    input,
                    cached_input,
                    output,
                    usd: 0.0,
                });
            }
        }
        Ok(selected)
    }

    fn per_million(&self, input: u64, cached: u64, output: u64) -> Option<f64> {
        let fresh = input.checked_sub(cached)?;
        Some(
            fresh as f64 * self.input
                + cached as f64 * self.cached_input
                + output as f64 * self.output,
        )
    }

    // Round up once per request. Before dispatch, allow for either cache rate.
    pub(super) fn nanos(&self, input: u64, cached: Option<u64>, output: u64) -> Option<u64> {
        let cached = cached.unwrap_or(if self.cached_input > self.input {
            input
        } else {
            0
        });
        let cost = (self.per_million(input, cached, output)? * 1000.0).ceil();
        (cost < u64::MAX as f64).then_some(cost as u64)
    }

    pub(super) fn add(mut self, usage: &Usage) -> Option<Self> {
        let input = usage.prompt_tokens?;
        let output = usage.completion_tokens?;
        if input.checked_add(output)? != usage.total_tokens? {
            return None;
        }
        self.usd += self.per_million(input, usage.cached(), output)? / 1_000_000.0;
        self.usd.is_finite().then_some(self)
    }

    pub(super) fn summary(&self) -> String {
        if self.usd > 0.0 && self.usd < 0.000001 {
            " (estimated task cost: under USD 0.000001)".into()
        } else {
            format!(" (estimated task cost: USD {:.6})", self.usd)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rates_require_an_explicit_exact_match() {
        assert!(Estimate::parse("PRICES", None, "m").unwrap().is_none());
        let raw = r#"{"M":{"input":1,"output":2}}"#;
        assert!(
            Estimate::parse("PRICES", Some(raw.into()), "m")
                .unwrap()
                .is_none()
        );
        for raw in [
            r#"{"m":{"input":1}}"#,
            r#"{"m":[1,2]}"#,
            r#"{"m":{"input":-1,"output":2}}"#,
            r#"{"m":{"input":1,"output":2,"cached_input":-1}}"#,
            r#"{"m":{"input":1,"output":2,"cached":0}}"#,
            "secret",
        ] {
            let error = Estimate::parse("PRICES", Some(raw.into()), "m")
                .err()
                .unwrap();
            assert!(error.contains("PRICES") && !error.contains(raw));
        }
    }

    #[test]
    fn never_price_missing_or_inconsistent_usage_or_round_to_free() {
        let estimate = || {
            Estimate::parse(
                "PRICES",
                Some(r#"{"m":{"input":0.1,"output":0}}"#.into()),
                "m",
            )
            .unwrap()
            .unwrap()
        };
        for usage in [
            json!({"total_tokens":1}),
            json!({"prompt_tokens":1,"completion_tokens":0}),
            json!({"prompt_tokens":1,"completion_tokens":0,"total_tokens":2}),
        ] {
            assert!(
                estimate()
                    .add(&serde_json::from_value(usage).unwrap())
                    .is_none()
            );
        }
        let usage = serde_json::from_value(
            json!({"prompt_tokens":1,"completion_tokens":0,"total_tokens":1,
            "prompt_tokens_details":{"cached_tokens":1}}),
        )
        .unwrap();
        let total = estimate().add(&usage).unwrap();
        assert!(total.summary().contains("under USD"));
    }
}
