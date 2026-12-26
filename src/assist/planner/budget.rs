//! A named account is shared across tasks and profiles. Keep the lock through
//! dispatch so a late settlement cannot overwrite another request's charge.

use super::{Selection, Usage, optional_limit, prices::Estimate};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const STORAGE: &str = "Cannot access the private Assist account ledger.";
const LIMIT: &str = "The Assist account budget is exhausted.";
const BILLION: u64 = 1_000_000_000;

pub(super) struct Account {
    name: String,
    max_tokens: Option<u64>,
    max_nanos: Option<u64>,
    prices: Option<Estimate>,
    last: Option<Ledger>,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Ledger {
    tokens: u64,
    nanousd: u64,
    unpriced: bool,
}

pub(super) struct Reservation {
    pub(super) cap: u32,
    before: Ledger,
    reserved: Ledger,
    path: PathBuf,
    _lock: File,
}

fn dollars(raw: &str) -> Option<u64> {
    let (whole, fraction) = raw.split_once('.').unwrap_or((raw, ""));
    if whole.is_empty()
        || raw.ends_with('.')
        || fraction.len() > 9
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let nanos = format!("{fraction:0<9}").parse().ok()?;
    whole
        .parse::<u64>()
        .ok()?
        .checked_mul(BILLION)?
        .checked_add(nanos)
}

impl Account {
    pub(super) fn from_env(
        selection: &Selection,
        prices: Option<Estimate>,
    ) -> Result<Option<Self>, String> {
        let field = selection.variable("ACCOUNT");
        let tokens = selection.variable("ACCOUNT_MAX_TOKENS");
        let usd = selection.variable("ACCOUNT_MAX_USD");
        let max_tokens = optional_limit(&tokens, std::env::var_os(&tokens), 0..=u64::MAX)?;
        let max_nanos = std::env::var_os(&usd)
            .map(|s| {
                s.to_str()
                    .and_then(dollars)
                    .ok_or_else(|| format!("Invalid {usd}."))
            })
            .transpose()?;
        let name = std::env::var_os(&field);
        if max_tokens.is_none() && max_nanos.is_none() {
            return if name.is_none() {
                Ok(None)
            } else {
                Err(format!("Set {tokens} or {usd} for this Assist account."))
            };
        }
        let name = name
            .and_then(|s| s.into_string().ok())
            .filter(|s| {
                (1..=32).contains(&s.len())
                    && s.bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            })
            .ok_or_else(|| format!("Set {field} to 1–32 lowercase ASCII letters or digits."))?;
        if max_nanos.is_some() && prices.is_none() {
            let rates = selection.variable("PRICES");
            return Err(format!("Set an exact model rate in {rates} to use {usd}."));
        }
        Ok(Some(Self {
            name,
            max_tokens,
            max_nanos,
            prices,
            last: None,
        }))
    }

    fn charge(&self, before: Ledger, input: u64, cached: Option<u64>, output: u64) -> Ledger {
        let cost = self
            .prices
            .map(|p| p.nanos(input, cached, output).unwrap_or(u64::MAX));
        Ledger {
            tokens: before.tokens.saturating_add(input).saturating_add(output),
            nanousd: before.nanousd.saturating_add(cost.unwrap_or(0)),
            unpriced: before.unpriced || cost.is_none(),
        }
    }

    fn permits(&self, debit: Ledger) -> bool {
        debit.tokens < u64::MAX
            && debit.nanousd < u64::MAX
            && self.max_tokens.is_none_or(|max| debit.tokens <= max)
            && self
                .max_nanos
                .is_none_or(|max| !debit.unpriced && debit.nanousd <= max)
    }

    pub(super) fn reserve(&self, input: u64, cap: u32) -> Result<Reservation, String> {
        let root = crate::config::data_dir().join("assist");
        if !root.is_absolute() {
            return Err(STORAGE.into());
        }
        super::super::ensure_root(&root)?;
        super::super::lifecycle::check_root(&root)?;
        let path = root.join(format!("budget-{}.json", self.name));
        // The lock inode stays in place when the ledger is atomically replaced.
        let lock = private(&path.with_extension("lock"), true).map_err(|_| STORAGE)?;
        fs2::FileExt::try_lock_exclusive(&lock).map_err(|_| "Cannot lock the Assist account.")?;
        let before = Ledger::read(&path)?;
        if before.unpriced && self.max_nanos.is_some() {
            return Err(
                "This Assist account has unpriced usage. Choose a new account for a USD limit."
                    .into(),
            );
        }
        // Find the largest affordable completion, including rounding and zero rates.
        let debit = |n| self.charge(before, input, None, u64::from(n));
        let (mut low, mut high) = (0, cap);
        while low < high {
            let mid = low + (high - low).div_ceil(2);
            if self.permits(debit(mid)) {
                low = mid;
            } else {
                high = mid - 1;
            }
        }
        if low == 0 {
            return Err(LIMIT.into());
        }
        let reserved = debit(low);
        reserved.save(&path)?;
        Ok(Reservation {
            cap: low,
            before,
            reserved,
            path,
            _lock: lock,
        })
    }

    pub(super) fn settle(&mut self, r: Reservation, raw: &Value) -> Result<(), String> {
        self.last = Some(r.reserved);
        // Only a complete, consistent breakdown can release the reservation.
        let Ok(usage) = Usage::deserialize(raw) else {
            return Ok(());
        };
        let (Some(input), Some(output), Some(total)) = (
            usage.prompt_tokens,
            usage.completion_tokens,
            usage.total_tokens,
        ) else {
            return Ok(());
        };
        if total == 0 || input.checked_add(output) != Some(total) || usage.cached() > input {
            return Ok(());
        }
        let cached = usage.prompt_tokens_details.and_then(|d| d.cached_tokens);
        let mut actual = self.charge(r.before, input, cached, output);
        // A response that ignored the completion cap cannot justify a refund.
        let over_cap = output > u64::from(r.cap);
        if over_cap {
            actual.tokens = actual.tokens.max(r.reserved.tokens);
            actual.nanousd = actual.nanousd.max(r.reserved.nanousd);
        }
        // Persist overages too, before refusing the result.
        actual.save(&r.path)?;
        self.last = Some(actual);
        if !self.permits(actual) || over_cap {
            return Err(LIMIT.into());
        }
        Ok(())
    }

    pub(super) fn append_summary(&self, summary: &mut String) {
        let Some(last) = self.last else { return };
        summary.push_str(&format!(
            " (Assist account {}: {} tokens",
            self.name, last.tokens
        ));
        if let Some(max) = self.max_tokens {
            summary.push_str(&format!(" of {max}"));
        }
        if !last.unpriced {
            let usd = |n: u64| format!("{}.{:09}", n / BILLION, n % BILLION);
            summary.push_str(&format!(", estimated USD {}", usd(last.nanousd)));
            if let Some(max) = self.max_nanos {
                summary.push_str(&format!(" of {}", usd(max)));
            }
        }
        summary.push(')');
    }
}

fn private(path: &Path, lock: bool) -> io::Result<File> {
    let mut options = File::options();
    options.read(true).write(lock).create(lock);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(not(unix))]
    if path.is_symlink() {
        return Err(io::Error::other(STORAGE));
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::other(STORAGE));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: Reading the effective user ID takes no arguments.
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 || meta.nlink() != 1
        {
            return Err(io::Error::other(STORAGE));
        }
    }
    Ok(file)
}

impl Ledger {
    fn read(path: &Path) -> Result<Self, String> {
        let file = match private(path, false) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(_) => return Err(STORAGE.into()),
        };
        let mut data = Vec::new();
        file.take(1025)
            .read_to_end(&mut data)
            .map_err(|_| STORAGE)?;
        if data.len() > 1024 {
            return Err(STORAGE.into());
        }
        serde_json::from_slice(&data).map_err(|_| STORAGE.into())
    }

    fn save(&self, path: &Path) -> Result<(), String> {
        let data = serde_json::to_vec(self).map_err(|_| STORAGE)?;
        let tmp = path.with_extension(uuid::Uuid::new_v4().to_string());
        let mut options = File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp).map_err(|_| STORAGE)?;
        if file
            .write_all(&data)
            .and_then(|_| file.sync_all())
            .and_then(|_| fs::rename(&tmp, path))
            .is_err()
        {
            let _ = fs::remove_file(tmp);
            return Err(STORAGE.into());
        }
        #[cfg(unix)]
        File::open(path.parent().ok_or(STORAGE)?)
            .and_then(|dir| dir.sync_all())
            .map_err(|_| STORAGE)?;
        Ok(())
    }
}
