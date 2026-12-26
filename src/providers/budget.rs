//! Reserve cold input under a SQLite write lock before sending. Each retry gets
//! its own row, so a crash or missing usage never silently refunds an attempt.

use super::{ChatRequest, Part, TurnRouting};
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

#[derive(Clone, Debug, Default)]
pub struct Policy {
    provider: String,
    limits: [u64; 3],
    pub uncached_compact_at: u64,
}

impl Policy {
    pub fn new(id: &str, config: &crate::config::ProviderConfig) -> Self {
        Self {
            provider: id.into(),
            limits: [
                config.turn_budget,
                config.session_budget,
                config.daily_budget,
            ]
            .map(Option::unwrap_or_default),
            uncached_compact_at: config.uncached_compact_at.unwrap_or(96_000),
        }
    }
}

#[derive(Clone, Debug)]
pub struct InputBudget {
    turn: String,
    session: Arc<OnceLock<String>>,
}

#[derive(Debug)]
pub struct BudgetExceeded(String);

impl std::fmt::Display for BudgetExceeded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for BudgetExceeded {}

impl InputBudget {
    pub fn new() -> Self {
        Self {
            turn: uuid::Uuid::new_v4().to_string(),
            session: Default::default(),
        }
    }

    pub fn bind(&self, session: &str) {
        self.session.get_or_init(|| session.to_owned());
    }

    async fn reserve(
        &self,
        log: &crate::usage::UsageLog,
        policy: &Policy,
        estimate: u64,
        diagnostic: &str,
    ) -> anyhow::Result<i64> {
        // A transcript save or index update can outlast SQLite's busy timeout.
        // Wait outside the usage mutex, before sending anything to the provider.
        let mut delay = Duration::from_millis(20);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            let result = {
                let mut db = log.db();
                db.busy_timeout(Duration::ZERO)?;
                let result = self.reserve_at(
                    &mut db,
                    policy,
                    estimate,
                    diagnostic,
                    chrono::Utc::now().timestamp(),
                );
                db.busy_timeout(crate::store::BUSY_WAIT)?;
                result
            };
            let error = match result {
                Ok(id) => return Ok(id),
                Err(error) => error,
            };
            if error
                .downcast_ref::<rusqlite::Error>()
                .and_then(rusqlite::Error::sqlite_error_code)
                != Some(rusqlite::ErrorCode::DatabaseBusy)
            {
                return Err(BudgetExceeded(error.to_string()).into());
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(BudgetExceeded(
                    "MAGE's usage database stayed busy for 30 seconds. No request was sent. Retry the turn.".into(),
                )
                .into());
            }
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(Duration::from_millis(250));
        }
    }

    fn reserve_at(
        &self,
        db: &mut Connection,
        policy: &Policy,
        estimate: u64,
        diagnostic: &str,
        now: i64,
    ) -> anyhow::Result<i64> {
        let session = self
            .session
            .get()
            .ok_or_else(|| anyhow::anyhow!("Missing input budget session."))?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let day = now.div_euclid(86400);
        for ((scope, sql), limit) in [
            (
                "turn",
                "SELECT COALESCE(SUM(input),0) FROM plan_requests WHERE turn=?1 AND provider=?2",
            ),
            (
                "session",
                "SELECT COALESCE(SUM(input),0) FROM plan_requests WHERE session=?1 AND provider=?2",
            ),
            (
                "daily",
                "SELECT COALESCE(SUM(input),0) FROM plan_requests WHERE day=?1 AND provider=?2",
            ),
        ]
        .into_iter()
        .zip(policy.limits)
        {
            if limit == 0 {
                continue;
            }
            let key: &dyn rusqlite::ToSql = match scope {
                "turn" => &self.turn,
                "session" => session,
                _ => &day,
            };
            let used =
                tx.query_row(sql, params![key, policy.provider], |r| r.get::<_, i64>(0))? as u64;
            if estimate > limit.saturating_sub(used) {
                let provider = &policy.provider;
                let setting = if provider == "chatgpt" {
                    format!("chatgpt_{scope}_budget or [provider.chatgpt] {scope}_budget")
                } else {
                    format!("[provider.{provider}] {scope}_budget")
                };
                anyhow::bail!(
                    "Stopped before another {provider} request. The {scope} budget has used or reserved {used} of {limit} uncached input tokens. The next request could use about {estimate}. Check /usage or adjust {setting}."
                );
            }
        }
        let estimate = i64::try_from(estimate)?;
        tx.execute("INSERT INTO plan_requests(provider,turn,session,day,input,estimate,diagnostic) VALUES(?,?,?,?,?,?,?)",
            params![policy.provider,self.turn,session,day,estimate,estimate,diagnostic])?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(id)
    }
}

pub fn settle(db: &Connection, id: i64, usage: super::Usage) -> rusqlite::Result<()> {
    if usage.context() > 0 {
        db.execute(
            "UPDATE plan_requests SET input=?, cached=? WHERE id=? AND cached IS NULL",
            params![
                usage.input_tokens.saturating_add(usage.cache_write_tokens) as i64,
                usage.cache_read_tokens as i64,
                id
            ],
        )?;
    }
    Ok(())
}

/// Compare the serialized fields that matter for prefix reuse. Only fingerprints
/// live in memory. The usage log records the category and position of a change.
#[derive(Default)]
struct Prefix {
    settings: u64,
    tools: u64,
    items: Vec<u64>,
}

impl Prefix {
    fn from_body(body: &Value) -> Self {
        use std::hash::{DefaultHasher, Hash, Hasher};
        fn fingerprint(value: &Value) -> u64 {
            let mut h = DefaultHasher::new();
            value.hash(&mut h);
            h.finish()
        }
        Self {
            settings: fingerprint(&json!([
                body["model"],
                body["reasoning"],
                body["prompt_cache_key"],
                body["system"],
                body["thinking"],
                body["reasoning_effort"],
                body["text"]
            ])),
            tools: fingerprint(&body["tools"]),
            items: body
                .get("input")
                .unwrap_or(&body["messages"])
                .as_array()
                .into_iter()
                .flatten()
                .map(fingerprint)
                .collect(),
        }
    }

    fn compare(&self, next: &Self) -> String {
        if self.settings != next.settings {
            return "Model, routing or settings changed".into();
        }
        if self.tools != next.tools {
            return "Tool definitions changed".into();
        }
        match self.items.iter().zip(&next.items).position(|(a, b)| a != b) {
            Some(0) => "Instructions changed".into(),
            Some(i) => format!("First change at input item {}", i + 1),
            None if self.items.len() > next.items.len() => "Input shortened".into(),
            None => format!("Prefix unchanged ({} items)", self.items.len()),
        }
    }
}

fn diagnose(route: &str, body: &Value) -> String {
    use std::sync::{Mutex, OnceLock};
    static LAST: OnceLock<Mutex<BTreeMap<String, Prefix>>> = OnceLock::new();
    let next = Prefix::from_body(body);
    let mut last = LAST
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if last.len() >= 128 && !last.contains_key(route) {
        last.pop_first();
    }
    let note = last.get(route).map_or_else(
        || "First request in this process".into(),
        |prior| prior.compare(&next),
    );
    last.insert(route.to_owned(), next);
    note
}

pub(super) struct Meter<'a> {
    policy: &'a Policy,
    budget: Option<&'a InputBudget>,
    estimate: u64,
    diagnostic: String,
    reservation: AtomicI64,
}

impl<'a> Meter<'a> {
    pub fn prepare(
        policy: &'a Policy,
        request: &ChatRequest<'a>,
        body: &Value,
        routing: Option<&TurnRouting<'_>>,
    ) -> anyhow::Result<(bytes::Bytes, Self)> {
        let encoded = bytes::Bytes::from(serde_json::to_vec(body)?);
        let diagnostic = routing.filter(|_| !crate::sdk::embedded()).map_or_else(
            || "Auxiliary request".into(),
            |route| diagnose(&format!("{}:{}", policy.provider, route.session_id), body),
        );
        // Include instructions and schemas, but estimate images separately from their base64 data.
        let mut bytes = encoded.len();
        let mut estimate = 0;
        for part in request.messages.iter().flat_map(|m| &m.parts) {
            if let Part::Image { data, .. } = part {
                bytes = bytes.saturating_sub(data.len());
                estimate += 1600;
            }
        }
        estimate += (bytes as u64).div_ceil(3);
        Ok((
            encoded,
            Self {
                policy,
                budget: request.budget,
                estimate,
                diagnostic,
                reservation: AtomicI64::new(0),
            },
        ))
    }

    pub async fn reserve(&self) -> anyhow::Result<()> {
        if let Some(budget) = self.budget {
            let id = budget
                .reserve(
                    crate::usage::get(),
                    self.policy,
                    self.estimate,
                    &self.diagnostic,
                )
                .await?;
            self.reservation.store(id, Ordering::Relaxed);
        }
        Ok(())
    }

    pub fn finish(self, usage: super::Usage) {
        if self.budget.is_some()
            && let Err(error) = settle(
                &crate::usage::get().db(),
                self.reservation.into_inner(),
                usage,
            )
        {
            tracing::warn!("Could not settle the input reservation. {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn diagnoses_prefix_changes_without_recording_content() {
        let mut body = json!({"model":"gpt","tools":["read"],"input":["instructions","secret"]});
        let initial = Prefix::from_body(&body);
        body["input"].as_array_mut().unwrap().push(json!("next"));
        assert!(
            initial
                .compare(&Prefix::from_body(&body))
                .contains("unchanged")
        );
        body["input"][1] = json!("changed");
        assert_eq!(
            initial.compare(&Prefix::from_body(&body)),
            "First change at input item 2"
        );
        body["tools"] = json!([]);
        assert_eq!(
            initial.compare(&Prefix::from_body(&body)),
            "Tool definitions changed"
        );
    }

    #[test]
    fn only_positive_configured_limits_apply() {
        let mut config = crate::config::ProviderConfig::default();
        assert_eq!(Policy::new("remote", &config).limits, [0; 3]);
        config.turn_budget = Some(42);
        config.session_budget = Some(0);
        config.local = Some(true);
        assert_eq!(Policy::new("mock", &config).limits, [42, 0, 0]);
    }

    #[test]
    fn unlimited_requests_still_count_toward_explicit_limits() {
        let log = crate::usage::UsageLog::open_at(std::path::Path::new(":memory:")).unwrap();
        let mut db = log.db();
        let budget = InputBudget::new();
        budget.bind("one");
        let policy = Policy::new("chatgpt", &Default::default());
        let id = budget.reserve_at(&mut db, &policy, 14_687, "", 0).unwrap();
        settle(
            &db,
            id,
            super::super::Usage {
                input_tokens: 14_687,
                ..Default::default()
            },
        )
        .unwrap();
        let strict = Policy {
            limits: [50_000, 0, 0],
            ..policy.clone()
        };
        assert!(budget.reserve_at(&mut db, &strict, 40_000, "", 0).is_err());
        for _ in 0..2 {
            let id = budget.reserve_at(&mut db, &policy, 74_261, "", 0).unwrap();
            settle(
                &db,
                id,
                super::super::Usage {
                    input_tokens: 100,
                    cache_read_tokens: 74_161,
                    ..Default::default()
                },
            )
            .unwrap();
        }
        assert_eq!(
            db.query_row("SELECT sum(input) FROM plan_requests", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            14_887
        );
        budget.reserve_at(&mut db, &policy, 510_000, "", 0).unwrap();
        assert!(budget.reserve_at(&mut db, &strict, 1, "", 0).is_err());
    }

    #[tokio::test]
    async fn busy_writer_delays_a_reservation_without_duplicating_it() {
        let path = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let log = crate::usage::UsageLog::open_at(&path).unwrap();
        let writer = crate::store::connect(&path).unwrap();
        let budget = InputBudget::new();
        budget.bind("one");
        let policy = Policy {
            provider: "chatgpt".into(),
            limits: [100, 0, 0],
            ..Default::default()
        };
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        {
            let pending = budget.reserve(&log, &policy, 60, "cancelled");
            tokio::pin!(pending);
            assert!(futures::poll!(&mut pending).is_pending());
        }
        {
            let pending = budget.reserve(&log, &policy, 60, "sent");
            tokio::pin!(pending);
            assert!(futures::poll!(&mut pending).is_pending());
            let timeout: u32 = log
                .db()
                .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
                .unwrap();
            assert_eq!(
                Duration::from_millis(timeout.into()),
                crate::store::BUSY_WAIT
            );
            writer.execute_batch("COMMIT").unwrap();
            pending.await.unwrap();
        }
        let error = budget.reserve(&log, &policy, 41, "").await.unwrap_err();
        assert!(error.is::<BudgetExceeded>());
        let attempts: (i64, String) = writer
            .query_row(
                "SELECT count(*), diagnostic FROM plan_requests",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(attempts, (1, "sent".into()));
        drop(writer);
        drop(log);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn separate_connections_share_reservations_and_only_refund_cached_input() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let a = crate::usage::UsageLog::open_at(&dir).unwrap();
        let b = crate::usage::UsageLog::open_at(&dir).unwrap();
        let policy = Policy {
            provider: "chatgpt".into(),
            limits: [100, 120, 150],
            ..Default::default()
        };
        let budget = |session: &str| {
            let budget = InputBudget::new();
            budget.bind(session);
            budget
        };
        let parent = budget("one");
        let child = parent.clone();
        let id = child
            .reserve_at(&mut a.db(), &policy, 80, "initial", 0)
            .unwrap();
        assert!(parent.reserve_at(&mut b.db(), &policy, 21, "", 0).is_err());
        settle(
            &a.db(),
            id,
            super::super::Usage {
                input_tokens: 10,
                cache_read_tokens: 70,
                ..Default::default()
            },
        )
        .unwrap();
        let id = parent.reserve_at(&mut b.db(), &policy, 90, "", 0).unwrap();
        settle(&b.db(), id, Default::default()).unwrap();
        assert!(child.reserve_at(&mut a.db(), &policy, 1, "", 0).is_err());
        assert!(
            budget("one")
                .reserve_at(&mut a.db(), &policy, 21, "", 0)
                .is_err()
        );
        assert!(
            budget("two")
                .reserve_at(&mut b.db(), &policy, 51, "", 0)
                .is_err()
        );
        assert!(
            budget("two")
                .reserve_at(&mut b.db(), &policy, 51, "", 86400)
                .is_ok()
        );
        assert!(
            budget("one")
                .reserve_at(&mut b.db(), &policy, 21, "", 86400)
                .is_err()
        );
        let other = Policy {
            provider: "other".into(),
            ..policy.clone()
        };
        let id = parent.reserve_at(&mut a.db(), &other, 100, "", 0).unwrap();
        settle(
            &a.db(),
            id,
            super::super::Usage {
                cache_write_tokens: 100,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(child.reserve_at(&mut b.db(), &other, 1, "", 0).is_err());
        drop((a, b));
        let _ = std::fs::remove_file(dir);
    }
}
