use super::*;
use action::{Action, ValidatedBatch};
use frame::{DisplayEpoch, DisplayId, Frame, FrameId, Rect};
use platform::{Desktop, Snapshot};
use workflow::Step;

/// Only this module can mint a permit. The backend consumes it by value and
/// cannot substitute a different frame or action after review.
pub(super) struct Permit<'a> {
    snapshot: &'a Snapshot,
    action: &'a Action,
    issued: Instant,
}

impl<'a> Permit<'a> {
    pub(super) fn consume(self) -> Result<(&'a Snapshot, &'a Action), String> {
        check()?;
        if self.issued.elapsed() > Duration::from_secs(2) {
            return Err("Expired input approval.".into());
        }
        Ok((self.snapshot, self.action))
    }
}

pub(super) struct Run<'a> {
    pub handoff: bool,
    pub session: &'a mut Session,
    pub root: &'a std::path::Path,
    pub desktop: &'a Desktop,
    pub review: &'a dyn Fn(String) -> bool,
    pub progress: &'a dyn Fn(String) -> bool,
}

// Check expiry after re-observation too. Reopening a stalled desktop must
// never revive an old approval, even if its final pixels match.
fn reviewed_target(
    original: &Snapshot,
    handoff: bool,
    review: impl FnOnce() -> bool,
    observe: impl FnOnce() -> Result<Snapshot, String>,
    elapsed: impl Fn() -> Duration,
    active: impl Fn() -> Result<(), String>,
) -> Result<Snapshot, String> {
    active()?;
    let valid = || {
        active()?;
        if elapsed() >= Duration::from_secs(30) {
            return Err("Review expired.".to_owned());
        }
        Ok(())
    };
    if !review() {
        return Err("Review declined.".into());
    }
    valid()?;
    let fresh = observe()?;
    valid()?;
    if !original.same_target(&fresh, handoff) {
        return Err("The desktop changed during review. Request a fresh observation.".into());
    }
    Ok(fresh)
}

fn now() -> u64 {
    START.elapsed().as_millis() as u64
}

fn controls(s: &Snapshot) -> Result<targeting::Snapshot, String> {
    let mut screen = review_controls(s)?;
    let bounds = screen.frame.bounds;
    screen
        .controls
        .retain(|c| c.rect.clip(bounds) == Some(c.rect));
    Ok(screen)
}

fn sensitive(map: &targeting::Snapshot) -> bool {
    map.controls.iter().any(|c| c.visible && c.protected())
}

// A field straddling displays can expose private pixels even when it is not a safe target.
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
fn review_controls(s: &Snapshot) -> Result<targeting::Snapshot, String> {
    let bounds = Rect {
        x: s.origin.0,
        y: s.origin.1,
        width: s.image.width(),
        height: s.image.height(),
    };
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let frame = Frame::full(
        FrameId(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)),
        DisplayId(s.display as u64 + 1),
        DisplayEpoch(1),
        now(),
        bounds,
        Some(s.window.into()),
    )?;
    #[cfg(target_os = "linux")]
    let mut controls = access::controls(s.pid)?;
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    let mut controls = platform::checked_controls(s)?;
    if controls
        .iter()
        .any(|c| c.focused && c.rect.clip(bounds) != Some(c.rect))
    {
        return Err("The focused control is outside this display.".into());
    }
    controls.retain(|c| c.rect.clip(bounds).is_some());
    Ok(targeting::Snapshot {
        frame,
        process: s.pid,
        window: s.window.into(),
        generation: s.window.into(),
        controls,
    })
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
fn review_controls(_: &Snapshot) -> Result<targeting::Snapshot, String> {
    Err("No accessibility adapter for this platform.".into())
}

pub(super) fn pause(ms: u64) -> Result<(), String> {
    let end = Instant::now() + Duration::from_millis(ms);
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        check()?;
        std::thread::sleep(left.min(Duration::from_millis(20)));
    }
    check()
}

fn grid(s: &Snapshot, rect: Rect) -> Result<(f64, f64), String> {
    let p = rect.center().ok_or("Empty target.")?;
    Ok((
        1000. * f64::from(p.x - s.origin.0) / f64::from(s.image.width()),
        1000. * f64::from(p.y - s.origin.1) / f64::from(s.image.height()),
    ))
}

fn checked_target(
    a: &Action,
    map: &targeting::Snapshot,
    pointer: (i32, i32),
    labels: Option<(&str, &str)>,
) -> Result<u64, String> {
    let focused = map
        .controls
        .iter()
        .filter(|c| c.focused)
        .collect::<Vec<_>>();
    if focused
        .iter()
        .any(|c| c.protected() || !c.enabled || !c.visible)
    {
        return Err("Unsafe focused control.".into());
    }
    match a {
        Action::Drag { x, y, to_x, to_y } => {
            let start = map.frame.grid_xy(*x, *y).ok_or("Invalid drag start.")?;
            let end = map.frame.grid_xy(*to_x, *to_y).ok_or("Invalid drag end.")?;
            let control = map.drag_between(start, end, labels)?;
            Ok(control.id)
        }
        Action::Press { .. } | Action::Type { .. } | Action::Paste { .. } => {
            if focused.len() != 1 || !focused[0].actionable {
                return Err("Need a single focused input control.".into());
            }
            if matches!(a, Action::Paste { .. }) {
                let role = focused[0].role.as_str();
                let editable = if cfg!(windows) {
                    role == "edit"
                } else if cfg!(target_os = "macos") {
                    matches!(role, "AXTextField" | "AXTextArea")
                } else {
                    matches!(role, "entry" | "text")
                };
                if !editable {
                    return Err("Paste requires a focused text entry.".into());
                }
            }
            Ok(focused[0].id)
        }
        Action::Click { x, y }
        | Action::DoubleClick { x, y }
        | Action::RightClick { x, y }
        | Action::Scroll { x, y, .. } => {
            let point = match (x, y) {
                (Some(x), Some(y)) => map.frame.grid_xy(*x, *y).ok_or("Outside target.")?,
                (None, None) => frame::DesktopPx {
                    x: pointer.0,
                    y: pointer.1,
                },
                _ => return Err("Incomplete position.".into()),
            };
            let control = map.hit(point)?;
            Ok(control.id)
        }
        _ => Err("Unsupported input.".into()),
    }
}

pub(super) fn describe(a: &Action) -> String {
    match a {
        Action::Type { text } => format!("Type {} characters (hidden)", text.chars().count()),
        Action::Paste { text } => {
            let method = if cfg!(target_os = "linux") {
                "Paste with an empty clipboard or type directly"
            } else {
                "Type directly without touching the clipboard"
            };
            format!("{method} ({} characters, hidden)", text.chars().count())
        }
        Action::Label { .. } => "Draw a label".into(),
        #[cfg(target_os = "linux")]
        Action::Open { text } if action::FOLDERS.contains(&text.as_str()) => {
            format!("Show {text:?} via org.freedesktop.FileManager1")
        }
        #[cfg(any(target_os = "macos", windows))]
        Action::Open { text } if action::FOLDERS.contains(&text.as_str()) => {
            format!("Show {text:?} in the system file manager")
        }
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        Action::Open { text } => match launch::destination(text) {
            Some(name) => format!("Activate {text:?} via {name}"),
            None => format!("No local activation for {text:?}"),
        },
        Action::Record { seconds } => {
            format!("Record this display for {seconds}s to a private GIF in assist/recordings")
        }
        Action::RecordWebm { seconds } => {
            format!(
                "Record this display for {seconds}s to a private silent WebM in assist/recordings"
            )
        }
        _ => format!("{a:?}"),
    }
}

fn next_input(batch: &ValidatedBatch, active: bool) -> Result<Action, String> {
    if !active {
        return Err("No observation budget left to verify another input.".into());
    }
    match batch.actions() {
        [
            action @ (Action::Click { .. }
            | Action::Press { .. }
            | Action::Type { .. }
            | Action::Paste { .. }
            | Action::Scroll { .. }),
        ] => Ok(action.clone()),
        _ => Err("Automatic planning requires one supported input per observation.".into()),
    }
}

/// One automatic run owns this history. Changed pixels cannot establish that an
/// input took effect, so even a fresh observation does not authorize a retry.
#[derive(Default)]
struct AutoInputs(Vec<(Action, u64)>);

enum Effect {
    New(String),
    Focus(targeting::Control),
    Enabled(targeting::Control),
}

impl Effect {
    fn prepare(expected: planner::Expectation, map: &targeting::Snapshot) -> Result<Self, String> {
        let effect = match expected {
            planner::Expectation::New(name) => Self::New(name),
            planner::Expectation::Focus(name) => Self::Focus(map.named(&name)?.clone()),
            planner::Expectation::Enabled(name, enabled) => {
                let control = map.observe_enabled(&name)?;
                if control.enabled == enabled {
                    return Err("Expected enabled state already holds.".into());
                }
                Self::Enabled(control.clone())
            }
        };
        effect.before(map)?;
        Ok(effect)
    }

    fn before(&self, map: &targeting::Snapshot) -> Result<(), &'static str> {
        match self {
            Self::New(name) => map.require_absent(name),
            Self::Focus(control) if !control.focused && map.named(&control.name)? == control => {
                Ok(())
            }
            Self::Focus(_) => Err("Expected focus target changed or already has focus."),
            Self::Enabled(control) if map.observe_enabled(&control.name)? == control => Ok(()),
            Self::Enabled(_) => Err("The expected control changed before input."),
        }
    }

    fn verify(&self, map: &targeting::Snapshot) -> Result<(), &'static str> {
        match self {
            Self::New(name) => map.named(name).map(|_| ()).map_err(
                |_| "Input sent but the expected new control was not verified. Check manually.",
            ),
            Self::Enabled(control) => {
                let mut expected = control.clone();
                expected.enabled = !expected.enabled;
                if map.observe_enabled(&control.name) == Ok(&expected) {
                    Ok(())
                } else {
                    Err(
                        "Input sent but the expected enabled state was not verified. Check manually.",
                    )
                }
            }
            Self::Focus(control) => {
                let mut expected = control.clone();
                expected.focused = true;
                if map.named(&control.name) == Ok(&expected)
                    && map.controls.iter().filter(|c| c.focused).count() == 1
                {
                    Ok(())
                } else {
                    Err("Input sent but the expected focus was not verified. Check manually.")
                }
            }
        }
    }
}

impl AutoInputs {
    fn reserve(&mut self, action: &Action, target: u64) -> Result<(), String> {
        let repeated = self.0.iter().any(|(prior, id)| {
            prior == action
                || (*id == target
                    && match (prior, action) {
                        (Action::Click { .. }, Action::Click { .. }) => true,
                        (Action::Scroll { delta: a, .. }, Action::Scroll { delta: b, .. }) => {
                            a.signum() == b.signum()
                        }
                        _ => false,
                    })
        });
        if repeated {
            return Err(format!(
                "Repeated automatic input blocked. Prior inputs sent: {}. Check the effect manually.",
                self.0.len()
            ));
        }
        self.0.push((action.clone(), target));
        Ok(())
    }
}

impl Run<'_> {
    fn share(
        &self,
        observed: &Snapshot,
        origin: &str,
    ) -> Result<(Snapshot, Option<image::RgbaImage>), String> {
        let screen = review_controls(observed)?;
        if sensitive(&screen) {
            return Err("Cannot share a screen containing sensitive controls.".into());
        }
        let masked = privacy::masked(observed, &screen.controls)?;
        let warning = if masked.is_some() {
            " Black rectangles cover detected fields or configured regions. Check the rest for secrets."
        } else {
            ""
        };
        let fresh = self.approve_preview(
            observed,
            format!("Share this screenshot and prompt with {origin}?{warning}"),
            masked.as_ref().unwrap_or(&observed.image),
        )?;
        let current = review_controls(&fresh)?;
        if current.controls != screen.controls || sensitive(&current) {
            return Err("Controls changed during screenshot review.".into());
        }
        check()?;
        Ok((fresh, masked))
    }

    #[cfg(feature = "assist-ocr")]
    fn local_plan(
        &mut self,
        mut observed: Snapshot,
        goal: &str,
        automatic: bool,
    ) -> Result<String, String> {
        let mut history = AutoInputs::default();
        let started = std::time::Instant::now();
        let limit = if automatic {
            super::cli::step_limit(4)
        } else {
            1
        };
        for turn in 1..=limit {
            check()?;
            if started.elapsed() >= Duration::from_secs(120) {
                return Err("Local planning time limit reached. Check the desktop.".into());
            }
            let Some(next) =
                self.local_turn(&observed, goal, &mut history, turn, limit, automatic)?
            else {
                return Ok(format!(
                    "The local planner proposed stopping after {} verified inputs. Check the result.",
                    history.0.len()
                ));
            };
            observed = next;
        }
        if automatic {
            Ok(format!(
                "Local planning stopped at the limit of {limit} verified inputs. Check the result."
            ))
        } else {
            Ok("One local input sent. Its expected control change was verified.".into())
        }
    }

    #[cfg(feature = "assist-ocr")]
    fn local_turn(
        &mut self,
        observed: &Snapshot,
        goal: &str,
        history: &mut AutoInputs,
        turn: usize,
        limit: usize,
        automatic: bool,
    ) -> Result<Option<Snapshot>, String> {
        let screen = review_controls(observed)?;
        if sensitive(&screen) {
            return Err("Local planning is unavailable with sensitive controls.".into());
        }
        let masked = privacy::masked(observed, &screen.controls)?;
        let image = masked.as_ref().unwrap_or(&observed.image);
        let fresh = self.approve_preview(
            observed,
            format!("Local planning {turn}/{limit}: analyze this screen on this device? No upload. Input requires a separate review."),
            image,
        )?;
        let current = review_controls(&fresh)?;
        if current.controls != screen.controls || sensitive(&current) {
            return Err("Controls changed during local model review.".into());
        }
        check()?;
        let proposal = vision::propose(image, goal, automatic)
            .inspect_err(|_| self.record_failure("local model response"))?;
        check()?;
        let Some(proposal) = proposal else {
            return Ok(None);
        };
        let planner::Decision::Actions(batch, Some(expected)) = proposal else {
            self.record_failure("missing local outcome");
            return Err("The local model must propose one input and one observable effect.".into());
        };
        check()?;
        self.verified_input(fresh, &batch, expected, None, history)
            .map(Some)
    }

    // Keep fixed stages only. Never store goals, responses, labels, actions or error strings.
    fn record_failure(&mut self, stage: &'static str) {
        let failures = &mut self.session.plan_failures;
        if failures.len() >= 8 {
            failures.pop_front();
        }
        failures.push_back(stage);
    }

    fn automatic(&mut self, mut observed: Snapshot, goal: &str) -> Result<String, String> {
        let mut client = planner::Planner::from_env()?;
        client.start_loop();
        let mut prompt = goal.to_owned();
        let mut history = AutoInputs::default();
        loop {
            let inputs = history.0.len();
            check()?;
            if inputs >= super::cli::step_limit(usize::MAX) {
                return Ok(format!(
                    "Automatic planning stopped at the limit of {inputs} verified inputs. Check the result."
                ));
            }
            if !client.active() {
                return Err("Automatic planning budget exhausted.".into());
            }
            let (fresh, masked) = self.share(&observed, &client.origin())?;
            observed = fresh;
            let decision = client
                .automatic(&prompt, masked.as_ref().unwrap_or(&observed.image))
                .inspect_err(|_| self.record_failure("provider response"))?;
            check()?;
            let (batch, expected) = match decision {
                planner::Decision::Answer(answer) => {
                    return Ok(format!(
                        "Unverified planner response after {inputs} inputs: {answer}"
                    ));
                }
                planner::Decision::Actions(batch, Some(name)) => (batch, name),
                planner::Decision::Actions(_, None) => {
                    self.record_failure("missing provider outcome");
                    return Err("Missing expected effect.".into());
                }
            };
            observed =
                self.verified_input(observed, &batch, expected, Some(&client), &mut history)?;
            prompt = format!(
                "Input {} was sent. The expected control change was verified. Inspect this new observation before deciding whether the goal is met.",
                history.0.len()
            );
        }
    }

    fn verified_input(
        &mut self,
        mut observed: Snapshot,
        batch: &ValidatedBatch,
        expected: planner::Expectation,
        client: Option<&planner::Planner>,
        history: &mut AutoInputs,
    ) -> Result<Snapshot, String> {
        let action = next_input(batch, client.is_none_or(planner::Planner::active))
            .inspect_err(|_| self.record_failure("input eligibility"))?;
        let expected = Effect::prepare(expected, &controls(&observed)?)
            .inspect_err(|_| self.record_failure("outcome eligibility"))?;
        if !self.desktop.supports(&action) {
            self.record_failure("unsupported input");
            return Err("Unsupported automatic input.".into());
        }
        let identity = (observed.window, observed.pid, observed.display);
        let previous = observed.image.clone();
        self.step(
            &mut observed,
            &Step::Act(action),
            &mut None,
            (1, 1),
            Some((client, history, &expected)),
        )
        .inspect_err(|_| self.record_failure("input review or delivery"))?;
        pause(200)?;
        let after = self
            .desktop
            .observe(Some(observed.display))
            .inspect_err(|_| self.record_failure("post-input observation"))?;
        if identity != (after.window, after.pid, after.display) || !observed.same_context(&after) {
            self.record_failure("post-input context");
            return Err("Target or activity changed after automatic input.".into());
        }
        if previous == after.image {
            self.record_failure("no visible change");
            return Err(
                "Input sent but no visible change detected. Check the target manually.".into(),
            );
        }
        expected
            .verify(&controls(&after)?)
            .inspect_err(|_| self.record_failure("unverified outcome"))?;
        Ok(after)
    }

    fn approve(&self, s: &Snapshot, message: String) -> Result<Snapshot, String> {
        self.approve_preview(s, message, &s.image)
    }

    fn approve_preview(
        &self,
        s: &Snapshot,
        message: String,
        preview: &image::RgbaImage,
    ) -> Result<Snapshot, String> {
        check()?;
        publish(preview)?;
        let start = Instant::now();
        let summary = format!(
            "Display {}, window {}, PID {}: {message}{}",
            s.display,
            s.window,
            s.pid,
            if self.handoff {
                " · Switch back to the target within 3s after approval."
            } else {
                ""
            }
        );
        reviewed_target(
            s,
            self.handoff,
            || (self.review)(summary),
            || {
                if self.handoff {
                    pause(3000)?;
                }
                self.desktop.observe(Some(s.display))
            },
            || start.elapsed(),
            check,
        )
    }

    pub fn execute(
        &mut self,
        mut observed: Snapshot,
        text: &str,
        mut numbers: Option<targeting::Numbers>,
        steps: Option<Vec<Step>>,
        context: &commands::Context<'_>,
    ) -> Result<String, String> {
        check()?;
        if text == "observe" {
            publish(&observed.image)?;
            return Ok(format!(
                "Display {}: {}×{}, window {}, PID {}.",
                observed.display,
                observed.image.width(),
                observed.image.height(),
                observed.window,
                observed.pid
            ));
        }
        if matches!(text, "controls" | "show numbers") {
            #[cfg(target_os = "linux")]
            let captured = std::time::Instant::now();
            let map = controls(&observed)?;
            let numbers = targeting::Numbers::new(&map, now());
            let mut list = Vec::new();
            for (i, (c, badge)) in numbers.entries().iter().zip(numbers.badges()).enumerate() {
                marks::number(
                    &mut observed.image,
                    badge.x - observed.origin.0 + if i < 9 { 6 } else { 0 },
                    badge.y - observed.origin.1 + 4,
                    i + 1,
                );
                list.push(format!(
                    "{}: {} {}",
                    i + 1,
                    c.role.escape_debug(),
                    c.name.escape_debug()
                ));
            }
            publish(&observed.image)?;
            #[cfg(target_os = "linux")]
            if text == "show numbers" && !numbers.entries().is_empty() {
                // If SHAPE is unavailable, the local preview remains usable.
                self.session.number_overlay =
                    platform::NumberOverlay::show(&observed, &numbers, captured).ok();
            }
            self.session.numbers = Some(numbers);
            return Ok(list.join("\n"));
        }
        let point = text.strip_prefix("point ");
        if let Some(name) = point.or_else(|| text.strip_prefix("read ")) {
            let (x, y, source) = point_at(&observed, name, point.is_some())?;
            self.session.metadata = Some(Metadata::Mark {
                display: observed.display,
                space: "display_1000",
                x,
                y,
                source,
            });
            if source == "ocr" {
                return Ok(format!("Mark: read-only OCR at {x:.1}, {y:.1}"));
            }
            return Ok(format!("Mark: {x:.1}, {y:.1}"));
        }
        let steps = if let Some(steps) = steps {
            steps
        } else if let Some(goal) = text
            .strip_prefix("local plan ")
            .or_else(|| text.strip_prefix("local auto "))
        {
            #[cfg(feature = "assist-ocr")]
            return self.local_plan(observed, goal, text.starts_with("local auto "));
            #[cfg(not(feature = "assist-ocr"))]
            {
                let _ = goal;
                return Err("Local planning requires assist-ocr.".into());
            }
        } else if let Some(goal) = text.strip_prefix("auto ") {
            return self.automatic(observed, goal);
        } else if let Some(prompt) = text
            .strip_prefix("ask ")
            .or_else(|| text.strip_prefix("follow "))
        {
            let mut client = if text.starts_with("follow ") {
                self.session
                    .planner
                    .take()
                    .ok_or("No active visual task. Start with ask.")?
            } else {
                planner::Planner::from_env()?
            };
            let (fresh, masked) = self.share(&observed, &client.origin())?;
            observed = fresh;
            let decision = client.observe(prompt, masked.as_ref().unwrap_or(&observed.image))?;
            self.session.planner = Some(client);
            match decision {
                planner::Decision::Answer(answer) => {
                    return Ok(format!("Planner answer (unverified): {answer}"));
                }
                planner::Decision::Actions(batch, _) => {
                    batch.actions().iter().cloned().map(Step::Act).collect()
                }
            }
        } else if let Some(name) = text.strip_prefix("click ") {
            vec![Step::Click(name.into())]
        } else {
            vec![Step::Act(
                commands::parse_with_context(text, &commands::language(), context)?
                    .ok_or("Unknown command. Use help or ask PROMPT.")?,
            )]
        };
        // Check the entire plan before the first effect, including workflow steps.
        let actions = steps
            .iter()
            .filter_map(|s| match s {
                Step::Act(a) => Some(a.clone()),
                Step::Click(_) => Some(Action::Click { x: None, y: None }),
                // Both endpoints are resolved again at delivery, not stored as coordinates.
                Step::Drag { .. } => Some(Action::Drag {
                    x: 100.,
                    y: 100.,
                    to_x: 200.,
                    to_y: 200.,
                }),
                _ => None,
            })
            .collect::<Vec<_>>();
        if !cfg!(target_os = "linux") && steps.iter().any(|s| matches!(s, Step::SwitchWindow(_))) {
            return Err("Window switching requires Linux X11.".into());
        }
        if steps.len() > super::cli::step_limit(steps.len()) {
            return Err("The sequence exceeds --max-steps. No steps were sent.".into());
        }
        if !actions.is_empty() {
            ValidatedBatch::with_support(actions, |a| {
                matches!(
                    a,
                    Action::Wait { .. }
                        | Action::Label { .. }
                        | Action::Box { .. }
                        | Action::Line { .. }
                        | Action::Record { .. }
                        | Action::RecordWebm { .. }
                        | Action::CopyRegion { .. }
                ) || self.desktop.supports(a)
                    || available(a)
            })?;
        }
        let deadline = Instant::now() + Duration::from_secs(120);
        if steps.len() > 1 {
            let summary = workflow::redacted_summary(
                "Review the whole sequence. Each effect still requires approval:",
                &steps,
            );
            observed = self.approve(&observed, summary)?;
        }
        let mut result = replay(
            &steps,
            observed,
            || {
                check()?;
                if Instant::now() >= deadline {
                    return Err("Task deadline reached.".into());
                }
                Ok(())
            },
            |display| self.desktop.observe(Some(display)),
            |frame, step, position| self.step(frame, step, &mut numbers, position, None),
        )?;
        if let [Step::Act(a)] = steps.as_slice() {
            self.session.scroll =
                commands::ScrollMemory::after_success(a, context.target, START.elapsed());
        }
        if (text.starts_with("ask ") || text.starts_with("follow "))
            && let Some(planner) = &mut self.session.planner
        {
            planner.delivered(steps.len());
            planner.append_estimate(&mut result);
        }
        Ok(result)
    }

    fn step(
        &self,
        s: &mut Snapshot,
        step: &Step,
        numbers: &mut Option<targeting::Numbers>,
        position: (usize, usize),
        automatic: Option<(Option<&planner::Planner>, &mut AutoInputs, &Effect)>,
    ) -> Result<String, String> {
        let mut named = None;
        let mut drag = None;
        if position.1 > 1 {
            // A previous step may have started an asynchronous repaint. Retry absence
            // only; duplicate, protected and obstructed targets are terminal errors.
            let targets: &[&str] = match step {
                Step::Click(label) if label.parse::<usize>().is_err() => &[label.as_str()],
                Step::Drag {
                    source,
                    destination,
                } => &[source.as_str(), destination.as_str()],
                _ => &[],
            };
            if !targets.is_empty() {
                self.await_targets(s, targets)?;
            }
        }
        let action = match step {
            Step::Point(name) => {
                let (x, y, source) = point_at(s, name, true)?;
                return Ok(format!("Mark: read-only {source} at {x:.1}, {y:.1}"));
            }
            Step::Drag {
                source,
                destination,
            } => {
                let map = controls(s)?;
                let (x, y) = grid(s, map.named(source)?.rect)?;
                let (to_x, to_y) = grid(s, map.named(destination)?.rect)?;
                drag = Some((source.as_str(), destination.as_str()));
                Action::Drag { x, y, to_x, to_y }
            }
            Step::SwitchWindow(title) => {
                #[cfg(target_os = "linux")]
                {
                    let target = self.desktop.switch_target(title)?;
                    let fresh = self.approve(
                        s,
                        format!(
                            "Switch window to {title:?}, XID {}, PID {}",
                            target.window, target.pid
                        ),
                    )?;
                    *s = self.desktop.switch_window(&fresh, title, target, &CANCEL)?;
                    *numbers = None;
                    // The focus event is synchronous, but the destination can
                    // repaint only after the server grab has been released.
                    pause(250)?;
                    let current = self.desktop.observe(Some(s.display))?;
                    if !s.same_context(&current) || self.desktop.switch_target(title)? != target {
                        return Err("Target changed after window switch.".into());
                    }
                    *s = current;
                    return Ok("Switched window.".into());
                }
                #[cfg(not(target_os = "linux"))]
                {
                    let _ = title;
                    return Err("Window switching requires Linux X11.".into());
                }
            }
            Step::Expect(name) | Step::WaitFor(name) => {
                if matches!(step, Step::Expect(_)) {
                    if controls(s)?.lookup(name)?.is_none() {
                        return Err("Expected control not found.".into());
                    }
                } else {
                    self.await_targets(s, &[name])?;
                }
                return Ok("Expectation met.".into());
            }
            Step::Click(name) => {
                let map = controls(s)?;
                let control = if let Ok(n) = name.parse() {
                    numbers
                        .take()
                        .ok_or("Request show numbers first.")?
                        .take(n, &map, now())?
                } else {
                    map.named(name)?.clone()
                };
                let (x, y) = grid(s, control.rect)?;
                named = Some((map, control));
                Action::Click {
                    x: Some(x),
                    y: Some(y),
                }
            }
            Step::Act(a) => a.clone(),
        };
        match &action {
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            Action::Open { text } => {
                if let Some(folder) = launch::folder(text) {
                    let folder = folder?;
                    self.approve(s, folder.description())?;
                    folder.show()?;
                    return Ok("Folder display requested.".into());
                }
                self.approve(s, describe(&action))?;
                launch::activate(text)?;
                return Ok("Application activation requested.".into());
            }
            Action::Wait { ms } => pause(*ms)?,
            Action::Label { .. } | Action::Box { .. } | Action::Line { .. } => {
                marks::draw(&mut s.image, &action)?;
                publish(&s.image)?;
                return Ok("Mark: annotated preview.".into());
            }
            Action::CopyRegion { .. } => {
                let image = marks::crop(&s.image, &action)?;
                #[cfg(target_os = "linux")]
                if !self.session.owner.starts_with("cli:") {
                    self.approve(s, "Replace clipboard with this region?".into())?;
                    clipboard::copy(image.clone())?;
                    publish(&image)?;
                    return Ok("Copied region to the clipboard.".into());
                }
                publish(&image)?;
                return Ok("Region preview only; clipboard unchanged.".into());
            }
            Action::Record { seconds } | Action::RecordWebm { seconds } => {
                *s = self.approve(s, describe(&action))?;
                #[cfg(target_os = "linux")]
                let mut indicator =
                    record::Indicator::show(s.origin, s.image.dimensions(), *seconds)?;
                let start = Instant::now();
                let mut previous = None;
                let capture = || {
                    let remaining = u64::from(*seconds).saturating_sub(start.elapsed().as_secs());
                    if previous != Some(remaining) {
                        if !(self.progress)(format!(
                            "Recording display {} · {remaining}s left. Stop cancels.",
                            s.display
                        )) {
                            return Err("Recording client closed.".into());
                        }
                        previous = Some(remaining);
                    }
                    #[cfg(target_os = "linux")]
                    indicator.update()?;
                    let next = self.desktop.observe(Some(s.display))?;
                    if !s.same_context(&next) {
                        return Err("Recording target changed.".into());
                    }
                    Ok(next.image)
                };
                return match action {
                    Action::RecordWebm { .. } => record::webm(self.root, *seconds, capture),
                    _ => record::record(self.root, *seconds, capture),
                };
            }
            _ => {
                let map = controls(s)?;
                if s.pid == 0
                    || s.pid == std::process::id()
                    || map.controls.iter().any(|c| c.focused && c.protected())
                {
                    return Err("Unsafe or unknown input target.".into());
                }
                let target = checked_target(&action, &map, s.pointer, drag)?;
                let expected = automatic.as_ref().map(|(_, _, effect)| *effect);
                let budget = if let Some((client, history, effect)) = automatic {
                    effect.before(&map)?;
                    history.reserve(&action, target)?;
                    client
                } else {
                    None
                };
                let description = if let Some((from, to)) = drag {
                    format!("Drag from {from:?} to {to:?}. {}", describe(&action))
                } else {
                    match &action {
                        Action::Type { text } | Action::Paste { text }
                            if text.chars().count() > 160
                                || text.chars().any(char::is_control)
                                || targeting::sensitive(text) =>
                        {
                            return Err("Enter sensitive, long or multiline text manually.".into());
                        }
                        Action::Type { text } => format!("Type “{}”", text.escape_debug()),
                        #[cfg(any(windows, target_os = "macos"))]
                        Action::Paste { text } => format!(
                            "Type “{}” directly without reading or changing the clipboard.",
                            text.escape_debug()
                        ),
                        #[cfg(not(any(windows, target_os = "macos")))]
                        Action::Paste { text } => format!(
                            "Paste “{}” via Ctrl+V using the empty X11 clipboard, or type directly if it is occupied and every character is mapped. Other X11 clients may read clipboard text. Never paste secrets.",
                            text.escape_debug()
                        ),
                        _ => describe(&action),
                    }
                };
                let mut summary = format!("Step {}/{}: {description}", position.0, position.1);
                if let Some(effect) = expected {
                    let (change, name) = match effect {
                        Effect::New(name) => ("new control", name),
                        Effect::Focus(control) => ("focus on", &control.name),
                        Effect::Enabled(control) => (
                            if control.enabled {
                                "disabled control"
                            } else {
                                "enabled control"
                            },
                            &control.name,
                        ),
                    };
                    summary.push_str(&format!(" Expect {change}: “{}”.", name.escape_debug()));
                }
                let review_started = Instant::now();
                let fresh = self.approve(s, summary)?;
                let current = controls(&fresh)?;
                if let Some(effect) = expected {
                    effect.before(&current)?;
                }
                if checked_target(&action, &current, fresh.pointer, drag)? != target {
                    return Err("The reviewed target changed.".into());
                }
                if let Some((original, control)) = named {
                    original.verify(&control, &current)?
                }
                if map.controls != current.controls {
                    return Err("Controls changed.".into());
                }
                if budget.is_some_and(|client| !client.active()) {
                    return Err("Planning budget expired during review.".into());
                }
                check()?;
                if review_started.elapsed() >= Duration::from_secs(30) {
                    return Err("Review expired during control verification.".into());
                }
                self.desktop.inject(
                    Permit {
                        snapshot: &fresh,
                        action: &action,
                        issued: Instant::now(),
                    },
                    &CANCEL,
                )?;
                if super::cli::slow() {
                    pause(250)?;
                }
                let after = self.desktop.observe(Some(fresh.display))?;
                if position.0 < position.1 && !fresh.same_input_target(&after) {
                    return Err("Target changed after input. Remaining steps cancelled.".into());
                }
                *s = after;
            }
        }
        Ok("Completed.".into())
    }
    fn await_targets(&self, s: &mut Snapshot, names: &[&str]) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            check()?;
            let map = controls(s)?;
            let mut ready = true;
            for name in names {
                ready &= map.lookup(name)?.is_some();
            }
            if ready {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err("Expected control not found.".into());
            }
            pause(150)?;
            let current = self.desktop.observe(Some(s.display))?;
            if !s.same_context(&current) {
                return Err("Target changed.".into());
            }
            *s = current;
        }
    }
}

fn replay(
    steps: &[Step],
    mut observed: Snapshot,
    active: impl Fn() -> Result<(), String>,
    observe: impl Fn(usize) -> Result<Snapshot, String>,
    mut apply: impl FnMut(&mut Snapshot, &Step, (usize, usize)) -> Result<String, String>,
) -> Result<String, String> {
    let mut result = "Completed.".to_string();
    for (index, step) in steps.iter().enumerate() {
        let failure = |error: String| step_failure(steps, index, error);
        active().map_err(failure)?;
        if index != 0 {
            let current = observe(observed.display).map_err(failure)?;
            active().map_err(failure)?;
            if !observed.same_context(&current) {
                return Err(failure("Target or user activity changed.".into()));
            }
            observed = current;
        }
        result = apply(&mut observed, step, (index + 1, steps.len())).map_err(failure)?;
    }
    Ok(result)
}

fn point_at(s: &Snapshot, name: &str, semantic: bool) -> Result<(f64, f64, &'static str), String> {
    if targeting::sensitive(name) {
        return Err("Cannot mark a secure field.".into());
    }
    let map = semantic.then(|| controls(s)).transpose()?;
    let local = map
        .as_ref()
        .map(|m| m.local_mark(name))
        .transpose()?
        .flatten();
    let (rect, source) = if let Some(rect) = local {
        (rect, "accessibility")
    } else {
        #[cfg(not(feature = "assist-ocr"))]
        return Err("No matching visible target. OCR requires assist-ocr.".into());
        #[cfg(feature = "assist-ocr")]
        {
            let labels = ocr::labels(&s.image, s.origin)?;
            let rect = match map {
                Some(map) => map.point(name, &labels)?,
                None => ocr::exact(&labels, name)?,
            };
            (rect, "ocr")
        }
    };
    let (x, y) = grid(s, rect)?;
    // A read-only annotation must never become the pixels used to approve later input.
    let mut image = s.image.clone();
    marks::draw(
        &mut image,
        &Action::Label {
            text: name.into(),
            x,
            y,
        },
    )?;
    publish(&image)?;
    Ok((x, y, source))
}

fn step_failure(steps: &[Step], index: usize, error: String) -> String {
    let prefix = workflow::redacted_summary(&format!("Completed steps: {index}"), &steps[..index]);
    format!(
        "Step {} of {}: {error}\n{prefix}\nCheck the desktop before retrying; the failed step may have taken effect.",
        index + 1,
        steps.len()
    )
}

fn available(action: &Action) -> bool {
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    if let Action::Open { text } = action {
        return launch::available(text);
    }
    let _ = action;
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn automatic_requires_one_input_and_a_verification_turn() {
        let input = Action::Click {
            x: Some(32.0),
            y: Some(64.0),
        };
        let one = ValidatedBatch::new(vec![input.clone()]).unwrap();
        assert_eq!(next_input(&one, true).unwrap(), input);
        assert!(next_input(&one, false).is_err());
        let multi = ValidatedBatch::new(vec![input.clone(), input]).unwrap();
        assert!(next_input(&multi, true).is_err());
        let wait = ValidatedBatch::new(vec![Action::Wait { ms: 500 }]).unwrap();
        assert!(next_input(&wait, true).is_err());
    }
    #[test]
    fn automatic_blocks_retries_across_observations_without_echoing_text() {
        let mut history = AutoInputs::default();
        let typed = Action::Type {
            text: "private".into(),
        };
        history.reserve(&typed, 1).unwrap();
        let key = |text: &str| {
            let batch = ValidatedBatch::new(vec![Action::Press { text: text.into() }]).unwrap();
            next_input(&batch, true).unwrap()
        };
        history.reserve(&key("enter"), 1).unwrap();
        assert!(history.reserve(&key("return"), 1).is_err());
        let error = history.reserve(&typed, 2).unwrap_err();
        assert!(!error.contains("private"));
        assert_eq!(history.0.len(), 2);
        assert!(AutoInputs::default().reserve(&typed, 1).is_ok());
    }

    #[test]
    fn automatic_blocks_pointer_retries_despite_jitter() {
        let mut history = AutoInputs::default();
        let click = |x| Action::Click {
            x: Some(x),
            y: Some(64.0),
        };
        history.reserve(&click(32.0), 1).unwrap();
        assert!(history.reserve(&click(33.0), 1).is_err());
        history.reserve(&click(250.0), 2).unwrap();
        let scroll = |delta| Action::Scroll {
            x: None,
            y: None,
            delta,
        };
        history.reserve(&scroll(120), 2).unwrap();
        assert!(history.reserve(&scroll(240), 2).is_err());
        history.reserve(&scroll(-120), 2).unwrap();
    }

    #[test]
    fn replay_aborts_at_failed_expectation_or_changed_context_without_retry() {
        use std::cell::Cell;
        let steps = [
            Step::Act(Action::Type {
                text: "secret".into(),
            }),
            Step::Expect("private".into()),
            Step::Act(Action::Press {
                text: "enter".into(),
            }),
        ];
        for fault in ["expect", "focus", "stop", "clock", "disconnect", "ok"] {
            let active = Cell::new(true);
            let mut delivered = vec![];
            let mut attempts = vec![];
            let result = replay(
                &steps,
                Snapshot::fixture(),
                || active.get().then_some(()).ok_or_else(|| fault.to_string()),
                |_| {
                    let mut fresh = Snapshot::fixture();
                    match fault {
                        "focus" => fresh.window += 1,
                        "stop" | "clock" => active.set(false),
                        "disconnect" => return Err("Lost display.".into()),
                        _ => (),
                    }
                    Ok(fresh)
                },
                |_, step, (index, _)| {
                    attempts.push(index);
                    if matches!(step, Step::Act(_)) {
                        delivered.push(index);
                    } else if fault == "expect" {
                        return Err("Expectation failed.".into());
                    }
                    Ok("done".into())
                },
            );
            if fault == "ok" {
                assert_eq!(result.unwrap(), "done");
                assert_eq!(delivered, [1, 3]);
            } else {
                let error = result.unwrap_err();
                assert!(error.starts_with("Step 2 of 3:") && error.contains("Completed steps: 1"));
                assert!(!error.contains("secret") && !error.contains("private"));
                assert_eq!(delivered, [1]);
                assert_eq!(
                    attempts,
                    if fault == "expect" {
                        vec![1, 2]
                    } else {
                        vec![1]
                    }
                );
            }
        }
    }

    #[test]
    fn stopped_declined_stale_and_slow_reviews_never_reach_delivery() {
        use std::cell::Cell;
        let calls = Cell::new(0);
        for case in [
            "stopped", "declined", "late", "focus", "pointer", "pixels", "ok",
        ] {
            let elapsed = Cell::new(Duration::ZERO);
            let active = Cell::new(true);
            let result = reviewed_target(
                &Snapshot::fixture(),
                false,
                || case != "declined",
                || {
                    assert_ne!(case, "declined");
                    let mut desktop = Snapshot::fixture();
                    match case {
                        "stopped" => active.set(false),
                        "late" => elapsed.set(Duration::from_secs(30)),
                        "focus" => desktop.window += 1,
                        "pointer" => desktop.pointer.0 += 1,
                        "pixels" => desktop.image.get_pixel_mut(0, 0).0[0] += 1,
                        _ => (),
                    }
                    Ok(desktop)
                },
                || elapsed.get(),
                || active.get().then_some(()).ok_or("Stopped.".into()),
            )
            .map(|_| calls.set(calls.get() + 1));
            assert_eq!(result.is_ok(), case == "ok");
        }
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn partial_failure_identifies_the_completed_steps_without_values() {
        let steps = [
            Step::Act(Action::Type {
                text: "private".into(),
            }),
            Step::Click("secret".into()),
            Step::Expect("target".into()),
        ];
        let error = step_failure(&steps, 2, "Focus lost.".into());
        assert!(error.starts_with(
            "Step 3 of 3: Focus lost.\nCompleted steps: 2\n1. type [redacted]\n2. click"
        ));
        assert!(!error.contains("private") && !error.contains("secret"));
    }

    #[test]
    fn review_hides_typed_content() {
        let summary = describe(&Action::Type {
            text: "private".into(),
        });
        assert!(!summary.contains("private"));
        assert!(summary.contains('7'));
    }

    #[test]
    fn sensitive_field_names_require_manual_interaction() {
        for name in [
            "Card Number",
            "One-time code",
            "Administrator privileges",
            "Password:",
        ] {
            assert!(targeting::sensitive(name));
        }
        assert!(!targeting::sensitive("Project title"));
    }
}
