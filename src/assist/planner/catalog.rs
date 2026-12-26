use super::{Planner, Protocol, Url};
use std::time::Duration;

impl Planner {
    /// Only replace a known API suffix. Never follow a provider-supplied link.
    fn catalog_url(&self) -> Result<Url, String> {
        let suffix = match self.protocol {
            Protocol::Chat => "/chat/completions".to_owned(),
            Protocol::Responses => "/responses".to_owned(),
            Protocol::Gemini => format!("/models/{}:generateContent", self.model),
        };
        let path = self
            .endpoint
            .path()
            .strip_suffix(suffix.as_str())
            .ok_or("This endpoint has no recognized model catalog path.")?;
        if path.contains('%') {
            return Err("Cannot resolve an encoded model catalog path.".into());
        }
        let mut url = self.endpoint.clone();
        url.set_path(&format!("{path}/models"));
        Ok(url)
    }

    pub(in crate::assist) fn discover(review: &impl Fn(String) -> bool) -> Result<String, String> {
        let mut planner = Self::from_env()?;
        let url = planner.catalog_url()?;
        if !review(format!(
            "List models with GET {url}{}? No prompt, screenshot or history will be sent.",
            if planner.chatgpt {
                " using MAGE ChatGPT sign-in"
            } else if planner.system_store.is_some() {
                " using the system credential store"
            } else if planner.key.is_some() {
                " using the configured credential"
            } else {
                ""
            }
        )) {
            return Err("Provider discovery was not approved.".into());
        }
        use crate::assist::check;
        check()?;
        planner.load_reviewed_key()?;
        let catalog = crate::runtime::block_on(async {
            let request = planner.exchange(url, None);
            tokio::pin!(request);
            loop {
                tokio::select! {
                    result = &mut request => break result,
                    _ = tokio::time::sleep(Duration::from_millis(50)) => check()?,
                }
            }
        })?;
        check()?;
        let gemini = planner.protocol == Protocol::Gemini;
        let entries = catalog[if gemini { "models" } else { "data" }]
            .as_array()
            .ok_or("Invalid provider model catalog.")?;
        let mut rows = std::collections::BTreeMap::new();
        for entry in entries.iter().take(512) {
            let Some(id) = entry[if gemini { "name" } else { "id" }].as_str() else {
                continue;
            };
            let id = id.strip_prefix("models/").unwrap_or(id);
            if id.is_empty()
                || id.len() > 128
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"./:_-".contains(&b))
            {
                continue;
            }
            let modalities = entry["architecture"]["input_modalities"]
                .as_array()
                .or_else(|| entry["input_modalities"].as_array());
            let vision = match modalities {
                Some(items) if items.iter().any(|v| v == "image") => "image advertised",
                Some(_) => "image not listed",
                None => "image unknown",
            };
            rows.insert(id, vision);
        }
        if rows.is_empty() {
            return Err("No displayable model IDs were returned.".into());
        }
        let mut out = vec![
            "Provider catalog (first page, up to 512 entries; no model was selected):".to_owned(),
        ];
        for (id, vision) in rows {
            out.push(format!("{id} · {vision}"));
        }
        Ok(out.join("\n"))
    }
}
