//! The CLI is a client of the same lease, planner and executor as the window.
use std::fs::File;
use std::io::{self, Read, Write};
#[cfg(windows)]
mod console;
#[cfg(target_os = "linux")]
mod hotkey;

use serde_json::json;
use tokio::sync::{mpsc, oneshot};

const HELP: &str = "Usage: mage assist [--provider ID] [--model ID] [--json] [--log] [--no-attachments] [--control | --dry-run] [--] REQUEST...
       mage assist [--json] [--log] [--no-attachments] [--control | --dry-run] [--lines]
       mage assist [--json] --complete [PREFIX...]
       mage assist [--json] [--log] [--no-attachments] --diagnostics
       mage assist [--json] --follow LABEL PROMPT...  (Linux, serve text LABEL)
       mage assist [--json] --global-stop  (native Linux X11: Ctrl+Alt+Escape)
       mage assist [--json] --global-pause (native Linux X11: Ctrl+Alt+Pause)
       mage assist [--json] --show (Linux, opt-in running GUI)
       mage assist [--json] stop|pause|resume

Without arguments, read one request per line. Use - for one whole stdin request.
With --control, stdin is one whole request unless --lines is explicit.
--json (or --ndjson) emits newline-delimited JSON including requested results.
--log writes redacted JSON events to stderr. Requested results on stdout can be private.
--no-attachments blocks planner screenshots (ask, visual follow and auto).
It does not disable local capture or text-only follow-ups.
--diagnostics reports local settings and capabilities without contacting a provider.
Use 'provider models' with --control for reviewed model discovery without a screenshot.
Use models check|install|remove vision|caption|planner|ocr|wav2vec to manage pinned local models.
Use caption [QUESTION] for an offline, read-only screen description.
Use local plan GOAL with --control for one reviewed, offline proposal.
Use local auto GOAL for up to four separately reviewed, verified offline inputs.
Use plan failures to inspect recent redacted planning stages in this session.
--slow pauses after native input and slows pointer motion on X11.
--max-steps N with --control lowers the request ceiling (1–16). Existing lower limits still apply.
--timeout SECONDS cancels each request after 1–600 seconds, including approval time.
--dry-run validates a single local action without opening a desktop or provider.
--complete lists matching commands and options without executing a request.
Inspect steps with 'inspect workflow NAME'. Use --control for 'edit workflow NAME JSON'.
Use 'portal probe', 'portal stream' or 'portal guard' for Wayland checks.
Use 'portal record 3' for a monitor or 'portal record window webm 3' for one window.
With WebM and audio, add 'mic' or 'system SERIAL' before the seconds to review audio.
SERIAL is a PipeWire Audio/Sink object.serial. System audio includes other applications.
On Sway, 'portal bind X Y' checks a monitor-local target without sending input.
Linux --control: sway click | sway scroll N | sway text TEXT | sway drag DX DY | sway key CODE
Set MAGE_SWAY_COMPOSITOR to the absolute compositor executable path.
stop requests cancellation of the active Assist request in this profile.
pause also blocks new requests. resume permits fresh work after the owner exits.
Observation only by default. --control requires review on the controlling terminal.";

pub(crate) const COMPLETIONS: &[&str] = &[
    "--complete",
    #[cfg(target_os = "linux")]
    "--global-stop",
    #[cfg(target_os = "linux")]
    "--global-pause",
    #[cfg(target_os = "linux")]
    "--show",
    "--control",
    "--diagnostics",
    "--dry-run",
    #[cfg(target_os = "linux")]
    "--follow",
    "--help",
    "--json",
    "--lines",
    "--log",
    "--max-steps",
    "--timeout",
    "--model",
    "--ndjson",
    "--no-attachments",
    "--provider",
    "--slow",
    "ask",
    "auto",
    #[cfg(feature = "assist-ocr")]
    "classify",
    #[cfg(feature = "assist-ocr")]
    "caption",
    "click",
    "controls",
    #[cfg(unix)]
    "delete recording",
    "display",
    "displays",
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    "drag",
    "dry run workflow",
    "dry-run workflow",
    #[cfg(feature = "assist-audio")]
    "duplex",
    "edit workflow",
    "follow text",
    "help",
    "hide numbers",
    "inspect workflow",
    "label",
    #[cfg(unix)]
    "list recordings",
    "list workflow",
    "list workflows",
    #[cfg(feature = "assist-audio")]
    "listen",
    #[cfg(feature = "assist-ocr")]
    "local auto",
    #[cfg(feature = "assist-ocr")]
    "local plan",
    #[cfg(feature = "assist-audio")]
    "narrate",
    "observe",
    "open",
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    "paste",
    "pause",
    "point",
    #[cfg(target_os = "linux")]
    "portal bind",
    #[cfg(target_os = "linux")]
    "portal guard",
    #[cfg(target_os = "linux")]
    "portal probe",
    #[cfg(target_os = "linux")]
    "portal record",
    #[cfg(target_os = "linux")]
    "portal record window",
    #[cfg(all(target_os = "linux", feature = "assist-webm"))]
    "portal record webm",
    #[cfg(all(target_os = "linux", feature = "assist-webm", feature = "assist-audio"))]
    "portal record webm mic",
    #[cfg(all(target_os = "linux", feature = "assist-webm", feature = "assist-audio"))]
    "portal record webm system",
    #[cfg(all(target_os = "linux", feature = "assist-webm"))]
    "portal record window webm",
    #[cfg(all(target_os = "linux", feature = "assist-webm", feature = "assist-audio"))]
    "portal record window webm mic",
    #[cfg(all(target_os = "linux", feature = "assist-webm", feature = "assist-audio"))]
    "portal record window webm system",
    #[cfg(target_os = "linux")]
    "portal stream",
    "press",
    "preview workflow",
    "provider models",
    "plan failures",
    "record",
    #[cfg(feature = "assist-webm")]
    "record webm",
    "resume",
    "scroll",
    #[cfg(target_os = "linux")]
    "serve text",
    "show numbers",
    "stop",
    #[cfg(target_os = "linux")]
    "sway click",
    #[cfg(target_os = "linux")]
    "sway drag",
    #[cfg(target_os = "linux")]
    "sway key",
    #[cfg(target_os = "linux")]
    "sway scroll",
    #[cfg(target_os = "linux")]
    "sway text",
    #[cfg(feature = "assist-audio")]
    "transcribe",
    "type",
    "wait",
];

fn complete(out: &mut impl Write, prefix: &str, json: bool) -> io::Result<()> {
    for &candidate in COMPLETIONS {
        if candidate.starts_with(prefix) {
            if json {
                event(out, "completion", candidate)?;
            } else {
                writeln!(out, "{candidate}")?;
            }
        }
    }
    if json {
        event(out, "done", "Completion finished.")?;
    }
    out.flush()
}

// The CLI runs one invocation per process, including all requests in --lines mode.
static NO_ATTACHMENTS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
static LOG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

pub(super) fn attachments_disabled() -> bool {
    NO_ATTACHMENTS.get().copied().unwrap_or(false)
}

static STEP_CEILING: std::sync::OnceLock<usize> = std::sync::OnceLock::new();

pub(super) fn step_limit(default: usize) -> usize {
    STEP_CEILING.get().copied().unwrap_or(default).min(default)
}

static SLOW: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

pub(super) fn slow() -> bool {
    SLOW.get().copied().unwrap_or(false)
}

#[derive(Default)]
struct Options {
    #[cfg(target_os = "linux")]
    show: bool,
    slow: bool,
    max_steps: Option<usize>,
    timeout: Option<std::time::Duration>,
    selection: super::planner::Selection,
    diagnostics: bool,
    #[cfg(target_os = "linux")]
    shortcut: Option<hotkey::Shortcut>,
    #[cfg(target_os = "linux")]
    follow: Option<(String, String)>,
    json: bool,
    no_attachments: bool,
    control: bool,
    dry_run: bool,
    lines: bool,
    completion: Option<String>,
    text: Option<String>,
}

fn parse(args: Vec<String>) -> Result<Option<Options>, &'static str> {
    let mut options = Options::default();
    let mut args = args.into_iter().peekable();
    while let Some(arg) = args.peek() {
        match arg.as_str() {
            "--json" | "--ndjson" => options.json = true,
            "--log" => {
                let _ = LOG.set(true);
            }
            "--no-attachments" => options.no_attachments = true,
            "--lines" => options.lines = true,
            "--control" => options.control = true,
            "--dry-run" => options.dry_run = true,
            flag if flag == "--timeout" || flag.starts_with("--timeout=") => {
                let option = args.next().unwrap();
                let seconds = option
                    .strip_prefix("--timeout=")
                    .map(str::to_owned)
                    .or_else(|| args.next())
                    .filter(|text| text.bytes().all(|c| c.is_ascii_digit()))
                    .and_then(|text| text.parse::<u64>().ok())
                    .filter(|n| (1..=600).contains(n))
                    .ok_or("Expected --timeout between 1 and 600 seconds.")?;
                if options
                    .timeout
                    .replace(std::time::Duration::from_secs(seconds))
                    .is_some()
                {
                    return Err("Specify --timeout only once.");
                }
                continue;
            }
            flag if flag == "--max-steps" || flag.starts_with("--max-steps=") => {
                let option = args.next().unwrap();
                let count = option
                    .strip_prefix("--max-steps=")
                    .map(str::to_owned)
                    .or_else(|| args.next())
                    .filter(|text| text.bytes().all(|c| c.is_ascii_digit()))
                    .and_then(|text| text.parse::<usize>().ok())
                    .filter(|n| (1..=16).contains(n))
                    .ok_or("Expected --max-steps between 1 and 16.")?;
                if options.max_steps.replace(count).is_some() {
                    return Err("Specify --max-steps only once.");
                }
                continue;
            }
            "--slow" => options.slow = true,
            flag if matches!(flag.split('=').next(), Some("--provider" | "--model")) => {
                let option = args.next().unwrap();
                let (key, inline) = option
                    .split_once('=')
                    .map_or((option.as_str(), None), |(key, value)| (key, Some(value)));
                let slot = if key == "--model" {
                    &mut options.selection.model
                } else {
                    &mut options.selection.profile
                };
                let value = inline
                    .map(str::to_owned)
                    .or_else(|| args.next())
                    .ok_or("Expected a provider or model ID.")?;
                if value.is_empty()
                    || value.len() > 256
                    || value.starts_with('-')
                    || value.chars().any(|c| !c.is_ascii_graphic())
                    || slot.replace(value).is_some()
                {
                    return Err("Expected a single valid provider or model ID.");
                }
                continue;
            }
            #[cfg(target_os = "linux")]
            "--follow" => {
                if options.lines
                    || options.control
                    || options.dry_run
                    || options.slow
                    || options.max_steps.is_some()
                {
                    return Err("--follow cannot be combined with request modes.");
                }
                args.next();
                let label = args.next().ok_or("Expected a session label.")?;
                let prompt = args.collect::<Vec<_>>().join(" ");
                if prompt.trim().is_empty() {
                    return Err("Expected a text follow-up.");
                }
                options.follow = Some((label, prompt));
                return Ok(Some(options));
            }
            #[cfg(target_os = "linux")]
            "--show" => {
                if options.max_steps.is_some()
                    || options.lines
                    || options.control
                    || options.dry_run
                    || options.slow
                    || options.selection.profile.is_some()
                    || options.selection.model.is_some()
                    || args.nth(1).is_some()
                {
                    return Err("--show cannot be combined with request options or arguments.");
                }
                options.show = true;
                return Ok(Some(options));
            }
            "--diagnostics" => {
                if options.max_steps.is_some()
                    || options.lines
                    || options.control
                    || options.dry_run
                    || options.slow
                    || args.nth(1).is_some()
                {
                    return Err(
                        "--diagnostics cannot be combined with request modes or arguments.",
                    );
                }
                options.diagnostics = true;
                return Ok(Some(options));
            }
            #[cfg(target_os = "linux")]
            "--global-stop" | "--global-pause" => {
                let shortcut = if arg == "--global-pause" {
                    hotkey::Shortcut::Pause
                } else {
                    hotkey::Shortcut::Stop
                };
                if options.max_steps.is_some()
                    || options.lines
                    || options.control
                    || options.dry_run
                    || options.slow
                    || options.selection.profile.is_some()
                    || options.selection.model.is_some()
                    || args.nth(1).is_some()
                {
                    return Err("Global shortcuts cannot be combined with request modes.");
                }
                options.shortcut = Some(shortcut);
                return Ok(Some(options));
            }
            "--complete" => {
                if options.lines
                    || options.control
                    || options.dry_run
                    || options.slow
                    || options.max_steps.is_some()
                {
                    return Err("--complete cannot be combined with request modes.");
                }
                options.completion = Some(args.skip(1).collect::<Vec<_>>().join(" "));
                return Ok(Some(options));
            }
            "--help" | "-h" => return Ok(None),
            "--" => {
                args.next();
                break;
            }
            "-" => break,
            flag if flag.starts_with('-') => {
                return Err("Unknown assist option. See mage assist --help.");
            }
            _ => break,
        }
        args.next();
    }
    let words: Vec<_> = args.collect();
    if words.is_empty() {
        // Never split a control payload into several commands without explicit consent.
        options.lines |= !options.control;
    } else if words != ["-"] {
        if options.lines {
            return Err("--lines reads stdin, not arguments.");
        }
        options.text = Some(words.join(" "));
    }
    if options.control && options.dry_run {
        return Err("--dry-run cannot be combined with --control.");
    }
    if options.max_steps.is_some() && !options.control {
        return Err("--max-steps requires --control.");
    }
    if options.slow && !options.control {
        return Err("--slow requires --control.");
    }
    Ok(Some(options))
}

// Preserve tabs and newlines in human output. Apply this after JSON serialization
// so a terminal can safely display NDJSON without changing the decoded text.
fn printable(text: &str) -> std::borrow::Cow<'_, str> {
    use std::fmt::Write;
    static HIDDEN: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let hidden = HIDDEN.get_or_init(|| regex::Regex::new(r"[\p{C}\p{Zl}\p{Zp}--[\n\t]]").unwrap());
    hidden.replace_all(text, |m: &regex::Captures<'_>| {
        let mut escaped = String::new();
        for unit in m[0].encode_utf16() {
            write!(escaped, "\\u{unit:04x}").unwrap();
        }
        escaped
    })
}

fn event(out: &mut impl Write, kind: &str, message: &str) -> io::Result<()> {
    let mut record = json!({"type": kind, "message": message});
    // OpenSky clients read text, while existing MAGE clients read message.
    if matches!(kind, "status" | "done") {
        record["text"] = json!(message);
    }
    writeln!(out, "{}", printable(&record.to_string()))?;
    out.flush()
}

#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum Failure {
    InvalidOptions,
    Disabled,
    EmptyRequest,
    InvalidAction,
    TerminalRequired,
    StdinFailed,
    RuntimeFailed,
    SignalFailed,
    PlannerSettings,
    AttachmentsDisabled,
    ControlRequired,
    FeatureUnavailable,
    ReviewDeclined,
    SessionRequired,
    RequestFailed,
    Busy,
    Paused,
    StopFailed,
    WorkerStopped,
    TimedOut,
    Interrupted,
}

// Progress, review cards and even failure messages can contain private text.
// Use a closed set of events that cannot carry any of those strings.
#[derive(serde::Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum LogEvent {
    Start,
    Request,
    Progress,
    Review,
    Decision { approved: bool },
    Done,
    Error { code: Failure, exit_code: i32 },
    Exit { exit_code: i32 },
}

fn logging() -> bool {
    LOG.get().copied().unwrap_or(false)
}

fn log(event: LogEvent) {
    if logging() {
        let _ = writeln!(io::stderr().lock(), "{}", json!(event));
    }
}

fn error(json: bool, code: Failure, message: &str) -> i32 {
    let exit = match code {
        Failure::InvalidOptions
        | Failure::Disabled
        | Failure::EmptyRequest
        | Failure::InvalidAction
        | Failure::PlannerSettings
        | Failure::TerminalRequired => 2,
        Failure::Interrupted => 130,
        _ => 1,
    };
    report_error(json, code, message, exit)
}

fn report_error(json: bool, code: Failure, message: &str, exit: i32) -> i32 {
    log(LogEvent::Error {
        code,
        exit_code: exit,
    });
    if json {
        let record = json!({"type": "error", "code": code, "exit_code": exit, "message": message});
        let _ = writeln!(io::stdout().lock(), "{}", printable(&record.to_string()));
    } else if !logging() {
        eprintln!("mage assist: {}", printable(message));
    }
    exit
}

fn terminal() -> Option<File> {
    #[cfg(unix)]
    {
        use std::io::IsTerminal;
        let tty = File::options()
            .read(true)
            .write(true)
            .open("/dev/tty")
            .ok()?;
        tty.is_terminal().then_some(tty)
    }
    #[cfg(windows)]
    {
        console::input()
    }
    #[cfg(not(any(unix, windows)))]
    None
}

#[cfg(any(unix, test))]
fn approved(answer: &[u8], challenge: &str) -> bool {
    answer.strip_suffix(b"\n") == Some(challenge.as_bytes())
}

// Never read an approval from stdin, even when stdin happens to be a terminal.
// A fresh challenge also prevents queued input from approving the next request.
fn review(tty: File, summary: String, guard: &super::RequestGuard) -> bool {
    if !review_active(guard) {
        return false;
    }
    #[cfg(any(unix, windows))]
    {
        #[cfg(unix)]
        use std::os::fd::AsRawFd;
        #[cfg(unix)]
        let mut tty = tty;
        let mut card = format!("\nReview: {}\n", summary.escape_debug());
        if let Some(png) = guard.review_preview() {
            let Ok(preview) = image::load_from_memory(&png) else {
                return false;
            };
            for row in preview.thumbnail(72, 22).to_luma8().rows() {
                for pixel in row {
                    card.push(b" .:-=+*#%@"[usize::from(pixel[0]) * 9 / 255] as char);
                }
                card.push('\n');
            }
        }
        let challenge = format!("yes {}", &uuid::Uuid::new_v4().simple().to_string()[..6]);
        #[cfg(windows)]
        {
            console::approve(tty, &card, &challenge, guard)
        }
        #[cfg(unix)]
        {
            if write!(
                tty,
                "{card}Type '{challenge}' to approve within 30 seconds, or Enter to decline: "
            )
            .and_then(|_| tty.flush())
            .is_err()
            {
                return false;
            }
            let mut fd = libc::pollfd {
                fd: tty.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            loop {
                if !review_active(guard) || std::time::Instant::now() >= deadline {
                    return false;
                }
                // SAFETY: fd describes one live, exclusively borrowed pollfd for this call.
                match unsafe { libc::poll(&mut fd, 1, 50) } {
                    0 => continue,
                    1 if fd.revents == libc::POLLIN && review_active(guard) => break,
                    _ => return false,
                }
            }
            let mut answer = [0; 64];
            tty.read(&mut answer)
                .is_ok_and(|len| approved(&answer[..len], &challenge))
                && std::time::Instant::now() < deadline
                && review_active(guard)
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (tty, summary);
        false
    }
}

fn review_active(guard: &super::RequestGuard) -> bool {
    !guard.closed.load(std::sync::atomic::Ordering::Acquire) && super::check().is_ok()
}

// Never let a previous request consume input meant for the next line.
struct ReviewReader {
    guard: std::sync::Arc<super::RequestGuard>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for ReviewReader {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            self.guard.close();
            let _ = thread.join();
        }
    }
}

enum Update {
    Progress(String),
    Review(String, std::sync::mpsc::Sender<bool>),
    Finished(Result<super::Response, String>),
}

// Portal callbacks run inside Tokio on the request thread. The CLI consumes
// updates on a separate thread, so only a review needs to wait for a reply.
struct Updates(mpsc::UnboundedSender<Update>);

impl Updates {
    fn progress(&self, status: String) -> bool {
        self.0.send(Update::Progress(status)).is_ok()
    }

    fn review(&self, summary: String) -> bool {
        let (answer, reply) = std::sync::mpsc::channel();
        self.0.send(Update::Review(summary, answer)).is_ok() && reply.recv().unwrap_or(false)
    }
}

const MAX_REQUEST: usize = 64 * 1024;

#[derive(Debug)]
enum InputError {
    TooLong,
    Read,
}

fn read_request(reader: impl io::BufRead, lines: bool) -> Result<Option<String>, InputError> {
    use io::BufRead;
    let mut text = String::new();
    let mut bounded = reader.take((MAX_REQUEST + 1) as u64);
    let result = if lines {
        bounded.read_line(&mut text)
    } else {
        bounded.read_to_string(&mut text)
    };
    // The byte limit can split a UTF-8 character in an oversized request.
    if bounded.limit() == 0 {
        return Err(InputError::TooLong);
    }
    let n = result.map_err(|_| InputError::Read)?;
    Ok((n != 0 || !lines).then_some(text))
}

// Do not use Tokio's blocking pool for terminal reads. Its runtime would wait
// for another line before exiting on Ctrl+C.
async fn input(lines: bool) -> Result<Option<String>, InputError> {
    let (tx, rx) = oneshot::channel();
    std::thread::spawn(move || {
        let _ = tx.send(read_request(io::stdin().lock(), lines));
    });
    rx.await.map_err(|_| InputError::Read)?
}

fn completed(out: &mut impl Write, message: &str) -> io::Result<()> {
    // Screen and provider text are data, never a source of event types.
    event(out, "done", message)
}

fn output(json: bool, message: &str) -> io::Result<()> {
    let mut out = io::stdout().lock();
    if json {
        completed(&mut out, message)
    } else {
        writeln!(out, "{}", printable(message))
    }
}

fn finish(out: &mut impl Write, reply: super::Response) -> io::Result<()> {
    if let Some(metadata) = reply.metadata {
        writeln!(out, "{}", printable(&json!(metadata).to_string()))?;
    }
    completed(out, &reply.message)
}

fn stop_remote(json: bool) -> i32 {
    super::stop();
    match super::stop_remote() {
        Ok(()) => i32::from(output(json, "Cancellation requested.").is_err()),
        Err(message) => error(
            json,
            Failure::StopFailed,
            if json {
                "Could not request cancellation."
            } else {
                &message
            },
        ),
    }
}

fn new_status(last: &mut Option<String>, message: &str) -> bool {
    let continuation = last
        .as_deref()
        .is_some_and(|old| !old.is_empty() && message.starts_with(old));
    *last = Some(message.to_owned());
    !continuation
}

async fn request(
    owner: String,
    text: String,
    tty: Option<File>,
    json: bool,
    timeout: Option<std::time::Duration>,
) -> i32 {
    if json && event(&mut io::stdout(), "status", "Processing request.").is_err() {
        return 1;
    }
    let (tx, mut rx) = mpsc::unbounded_channel();
    let guard = std::sync::Arc::new(super::RequestGuard::default());
    let mut reader = ReviewReader {
        guard: guard.clone(),
        thread: None,
    };
    let worker = guard.clone();
    std::thread::spawn(move || {
        let updates = Updates(tx);
        let result = super::request(
            owner,
            text,
            &worker,
            |summary| updates.review(summary),
            |status| updates.progress(status),
        );
        let _ = updates.0.send(Update::Finished(result));
    });
    let deadline = async {
        match timeout {
            Some(duration) => tokio::time::sleep(duration).await,
            None => std::future::pending::<()>().await,
        }
    };
    tokio::pin!(deadline);
    let mut last_status = None;
    loop {
        let update = tokio::select! {
            biased;
            _ = &mut deadline => {
                // Close just this admission. Do not race the next line against
                // pending input cleanup, even if the timeout fell during review.
                guard.close();
                while let Some(update) = rx.recv().await {
                    match update {
                        Update::Review(_, answer) => { let _ = answer.send(false); }
                        Update::Progress(_) => (),
                        Update::Finished(_) => break,
                    }
                }
                return error(json, Failure::TimedOut,
                    "Request timed out. Check the target before trying again.");
            }
            update = rx.recv() => match update {
                Some(update) => update,
                None => break,
            }
        };
        match update {
            Update::Progress(message) => {
                log(LogEvent::Progress);
                if json {
                    if event(&mut io::stdout(), "status", &message).is_err() {
                        super::stop();
                        return 1;
                    }
                } else if !logging() && new_status(&mut last_status, &message) {
                    eprintln!("{}", printable(&message));
                }
            }
            Update::Review(summary, answer) => {
                log(LogEvent::Review);
                last_status = None;
                if json && event(&mut io::stdout(), "action", "Review required.").is_err() {
                    let _ = answer.send(false);
                    return 1;
                }
                let Some(file) = tty.as_ref().and_then(|t| t.try_clone().ok()) else {
                    log(LogEvent::Decision { approved: false });
                    let _ = answer.send(false);
                    continue;
                };
                if let Some(previous) = reader.thread.take() {
                    let _ = previous.join();
                }
                let admission = guard.clone();
                reader.thread = Some(std::thread::spawn(move || {
                    let approved = review(file, summary, &admission) && review_active(&admission);
                    log(LogEvent::Decision { approved });
                    let _ = answer.send(approved);
                }));
            }
            Update::Finished(Ok(reply)) => {
                if json {
                    return i32::from(finish(&mut io::stdout().lock(), reply).is_err());
                }
                return i32::from(output(false, &reply.message).is_err());
            }
            Update::Finished(Err(message)) => {
                #[cfg(target_os = "linux")]
                if message == super::sway_portal::UNKNOWN {
                    return error(json, Failure::RequestFailed, &message);
                }
                let code = match message.as_str() {
                    super::LEASE_BUSY | "Another Assist task is active." => Failure::Busy,
                    "Assist is paused. Use resume to start fresh." => Failure::Paused,
                    "Planner attachments are disabled." => Failure::AttachmentsDisabled,
                    "This command requires --control."
                    | "Sway input requires interactive CLI --control." => Failure::ControlRequired,
                    "Audio devices require the assist-audio feature."
                    | "Model management requires the assist-ocr feature."
                    | "Classification requires assist-ocr."
                    | "Duplex requires assist-audio."
                    | "Narration requires assist-audio and local-voice." => {
                        Failure::FeatureUnavailable
                    }
                    "Microphone declined."
                    | "Speech declined."
                    | "Duplex voice declined."
                    | "Live voice declined."
                    | "Recording declined."
                    | "Text session declined."
                    | "Text sharing declined." => Failure::ReviewDeclined,
                    "No active visual task. Start with ask." => Failure::SessionRequired,
                    // A missing provider must not mask an earlier control or capture refusal.
                    reason if super::planner::settings_error().as_deref() == Some(reason) => {
                        Failure::PlannerSettings
                    }
                    _ => Failure::RequestFailed,
                };
                return error(
                    json,
                    code,
                    if json {
                        "Request failed or declined."
                    } else {
                        &message
                    },
                );
            }
        }
    }
    error(json, Failure::WorkerStopped, "Desktop assistance stopped.")
}

fn dry_run(text: &str) -> Result<String, String> {
    let root = crate::config::data_dir().join("assist");
    super::dry_run(&root, text)
}

async fn session(mut options: Options) -> i32 {
    let mode = if options.control {
        "control"
    } else {
        "observe"
    };
    let owner = format!("cli:{mode}:{}", uuid::Uuid::new_v4());
    let mut exit = 0;
    loop {
        let text = match options.text.take() {
            Some(text) if text.len() > MAX_REQUEST => Err(InputError::TooLong),
            Some(text) => Ok(Some(text)),
            None => input(options.lines).await,
        };
        let text = match text {
            Ok(Some(text)) => text,
            Ok(None) => return exit,
            Err(InputError::Read) => {
                return error(options.json, Failure::StdinFailed, "Could not read stdin.");
            }
            Err(InputError::TooLong) => {
                return error(
                    options.json,
                    Failure::InvalidOptions,
                    "Request exceeds 64 KiB.",
                );
            }
        };
        let text = text.trim_end_matches(['\r', '\n']);
        if options.lines && text.trim().is_empty() {
            continue;
        }
        log(LogEvent::Request);
        let code = if text.trim().is_empty() {
            error(
                options.json,
                Failure::EmptyRequest,
                "A request is required.",
            )
        } else if options.dry_run {
            match dry_run(text) {
                Ok(message) => {
                    if output(options.json, &message).is_err() {
                        return 1;
                    }
                    0
                }
                _ => error(
                    options.json,
                    Failure::InvalidAction,
                    "Expected a valid local action or bound workflow.",
                ),
            }
        } else if text.trim().eq_ignore_ascii_case("stop") {
            stop_remote(options.json)
        } else {
            let tty = if options.control {
                let Some(file) = terminal() else {
                    return error(
                        options.json,
                        Failure::TerminalRequired,
                        "--control requires a controlling terminal.",
                    );
                };
                Some(file)
            } else {
                None
            };
            request(
                owner.clone(),
                text.to_owned(),
                tty,
                options.json,
                options.timeout,
            )
            .await
        };
        if code != 0 {
            exit = code;
        } else {
            log(LogEvent::Done);
        }
        if !options.lines {
            return exit;
        }
    }
}

// Never serialize the config, paths, screen content or provider errors.
fn diagnostics(out: &mut impl Write, json: bool) -> io::Result<()> {
    let paused = crate::config::data_dir()
        .join("assist/paused")
        .try_exists()
        .ok();
    let report = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "enabled": super::enabled(),
        "paused": paused,
        "audio_build": cfg!(feature = "assist-audio"),
        "ocr_build": cfg!(feature = "assist-ocr"),
        "webm_build": cfg!(feature = "assist-webm"),
        "x11_stop_build": cfg!(target_os = "linux"),
        "wayland_input": false,
    });
    #[cfg(unix)]
    let report = {
        let mut report = report;
        let root = crate::config::data_dir().join("assist");
        report["recording"] = json!(super::record::status(&root));
        report
    };
    let options = json!({
        "attachments_disabled": attachments_disabled(),
        "log": logging(),
    });
    if json {
        let event = json!({"type":"diagnostics", "report":report, "options":options});
        writeln!(out, "{event}")?;
        completed(out, "Local build and profile diagnostics.")
    } else {
        let mut report = report;
        report["options"] = options;
        writeln!(out, "{report:#}")
    }
}

pub fn run(args: Vec<String>) -> i32 {
    let json = args
        .iter()
        .any(|arg| matches!(arg.as_str(), "--json" | "--ndjson"));
    let parsed = parse(args);
    log(LogEvent::Start);
    let exit_code = match parsed {
        Ok(Some(options)) => run_options(options),
        Ok(None) => i32::from(output(json, HELP).is_err()),
        Err(message) => error(json, Failure::InvalidOptions, message),
    };
    log(LogEvent::Exit { exit_code });
    exit_code
}

fn run_options(mut options: Options) -> i32 {
    let json = options.json;
    if options.timeout.is_some()
        && (options.show
            || options.diagnostics
            || options.follow.is_some()
            || options.dry_run
            || options.completion.is_some()
            || {
                #[cfg(target_os = "linux")]
                {
                    options.shortcut.is_some()
                }
                #[cfg(not(target_os = "linux"))]
                {
                    false
                }
            })
    {
        return error(
            json,
            Failure::InvalidOptions,
            "--timeout requires a live request.",
        );
    }
    let _ = NO_ATTACHMENTS.set(options.no_attachments);
    if let Some(max) = options.max_steps {
        let _ = STEP_CEILING.set(max);
    }
    let _ = SLOW.set(options.slow);
    if let Err(reason) = options.selection.install() {
        return error(json, Failure::InvalidOptions, reason);
    }
    if options.diagnostics {
        return i32::from(diagnostics(&mut io::stdout().lock(), json).is_err());
    }
    if let Some(prefix) = &options.completion {
        return i32::from(complete(&mut io::stdout().lock(), prefix, json).is_err());
    }
    if !options.dry_run
        && options
            .text
            .as_deref()
            .is_some_and(|text| text.trim().eq_ignore_ascii_case("stop"))
    {
        return stop_remote(json);
    }
    if !super::enabled() {
        return error(json, Failure::Disabled, "Desktop assistance is disabled.");
    }
    #[cfg(target_os = "linux")]
    if options.show {
        if super::show::request().is_err() {
            return error(json, Failure::Busy, "No idle Assist window is available.");
        }
        return i32::from(output(json, "Assist window requested.").is_err());
    }
    #[cfg(target_os = "linux")]
    if let Some((label, prompt)) = options.follow {
        let root = crate::config::data_dir().join("assist");
        return match super::planner::continuity::request(&root, &label, &prompt) {
            Ok(answer) if json => i32::from(output(true, &answer).is_err()),
            Ok(answer) => i32::from(output(false, &answer.escape_debug().to_string()).is_err()),
            Err(_) => error(
                json,
                Failure::RequestFailed,
                "No active text session, or the request was declined.",
            ),
        };
    }
    #[cfg(target_os = "linux")]
    if let Some(shortcut) = options.shortcut {
        return match hotkey::listen(json, shortcut) {
            Ok(()) => 0,
            Err(e) => error(json, Failure::SignalFailed, &e.to_string()),
        };
    }
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return error(
            json,
            Failure::RuntimeFailed,
            "Could not start the assist runtime.",
        );
    };
    let interrupted = if options.control {
        "Interrupted. The outcome of any input already sent is unknown. Check the target before trying again."
    } else {
        "Interrupted."
    };
    runtime.block_on(async {
        tokio::select! {
            biased;
            signal = shutdown_signal() => {
                super::stop();
                match signal {
                    Ok(exit) => report_error(json, Failure::Interrupted, interrupted, exit),
                    Err(_) => error(json, Failure::SignalFailed, "Could not listen for interrupts."),
                }
            }
            code = session(options) => code,
        }
    })
}

async fn shutdown_signal() -> io::Result<i32> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminate = signal(SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result.map(|()| 130),
            _ = terminate.recv() => Ok(143),
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await.map(|()| 130)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_suppresses_duplicate_and_growing_statuses() {
        let mut last = None;
        assert!(new_status(&mut last, "Recording"));
        assert!(!new_status(&mut last, "Recording"));
        assert!(!new_status(&mut last, "Recording one"));
        assert!(new_status(&mut last, "Recording two"));
        assert!(new_status(&mut last, "Paused"));
        assert!(new_status(&mut last, "Recording"));
    }

    #[test]
    fn terminal_escapes_control_and_format_characters_but_json_round_trips() {
        let text = "안녕 🚀\n\t\r\x1b[2J\u{85}\u{202e}\u{2028}\u{e0001}";
        assert_eq!(
            printable(text),
            "안녕 🚀\n\t\\u000d\\u001b[2J\\u0085\\u202e\\u2028\\udb40\\udc01"
        );
        let mut bytes = Vec::new();
        completed(&mut bytes, text).unwrap();
        let wire = String::from_utf8(bytes).unwrap();
        assert_eq!(wire.lines().count(), 1);
        assert!(wire.contains(r"\u0085\u202e\u2028\udb40\udc01"));
        let value: serde_json::Value = serde_json::from_str(&wire).unwrap();
        assert_eq!(value["text"], text);
        assert_eq!(value["message"], text);
    }

    #[tokio::test]
    async fn portal_callbacks_can_report_progress_and_review_inside_tokio() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let updates = Updates(tx);
        assert!(updates.progress("Recording".into()));
        assert!(matches!(rx.recv().await, Some(Update::Progress(s)) if s == "Recording"));
        let terminal = std::thread::spawn(move || {
            let Some(Update::Review(_, answer)) = rx.blocking_recv() else {
                panic!("Expected a review.");
            };
            answer.send(true).unwrap();
        });
        assert!(updates.review("Recheck".into()));
        terminal.join().unwrap();
        assert!(!updates.progress("Recording".into()));
        assert!(!updates.review("Recheck".into()));
    }

    #[test]
    fn oversized_input_never_becomes_a_partial_command() {
        let mut input = vec![b'x'; MAX_REQUEST];
        assert!(read_request(input.as_slice(), false).is_ok());
        input.extend_from_slice(b"\nresume\n");
        for lines in [true, false] {
            assert!(read_request(input.as_slice(), lines).is_err());
        }
        assert_eq!(read_request(&b""[..], true).unwrap(), None);
    }

    #[test]
    fn observation_is_default_and_literal_text_is_preserved() {
        let options = parse(vec!["type".into(), "  hello ".into()])
            .unwrap()
            .unwrap();
        assert!(!options.control);
        assert_eq!(options.text.as_deref(), Some("type   hello "));
        assert!(parse(vec!["--yes".into()]).is_err());
        assert!(parse(vec!["--lines".into(), "type hello".into()]).is_err());
    }

    #[test]
    fn piped_yes_or_an_old_answer_is_not_approval() {
        assert!(!approved(b"yes\n", "yes 123456"));
        assert!(!approved(b"yes 123455\n", "yes 123456"));
        assert!(approved(b"yes 123456\n", "yes 123456"));
    }

    #[test]
    fn typed_marks_precede_done_and_cannot_embed_preview_bytes() {
        let mut bytes = Vec::new();
        finish(
            &mut bytes,
            super::super::Response {
                message: "Reviewed".into(),
                preview: Some(vec![17, 99]),
                metadata: Some(super::super::Metadata::Mark {
                    display: 2,
                    space: "display_1000",
                    x: 23.4,
                    y: 98.0,
                    source: "accessibility",
                }),
            },
        )
        .unwrap();
        let rows = String::from_utf8(bytes).unwrap();
        let events: Vec<serde_json::Value> = rows
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            events,
            [
                json!({"type":"mark","space":"display_1000","display":2,"x":23.4,"y":98.0,"source":"accessibility"}),
                json!({"type":"done","message":"Reviewed","text":"Reviewed"})
            ]
        );
    }

    #[test]
    fn events_are_one_json_object_per_line() {
        let mut out = Vec::new();
        event(&mut out, "status", "one\ntwo").unwrap();
        completed(&mut out, "Mark: private label\nprivate screen").unwrap();
        let lines = String::from_utf8(out).unwrap();
        assert!(lines.contains("Mark: private"));
        let events: Vec<serde_json::Value> = lines
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["type"], "status");
        assert_eq!(events[0]["text"], "one\ntwo");
        assert_eq!(events[0]["message"], events[0]["text"]);
        assert_eq!(events[1]["type"], "done");
        assert_eq!(events[1]["message"], "Mark: private label\nprivate screen");
    }
}
