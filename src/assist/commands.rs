//! Local recognition uses only the caller's snapshot. No execution or model fallback happens here.

use super::action::{Action, FOLDERS, app_id};
use regex::Regex;
use std::{borrow::Cow, sync::LazyLock, time::Duration};

mod numbers;
mod phrasebook;

pub(super) use numbers::{NumberCommand, number_command};

#[derive(Debug)]
pub struct ScrollMemory {
    target: String,
    at: Duration,
    direction: i32,
}

impl ScrollMemory {
    pub fn after_success(action: &Action, target: &str, at: Duration) -> Option<Self> {
        match action {
            Action::Scroll { delta, .. } if *delta != 0 && !target.is_empty() => Some(Self {
                target: target.into(),
                at,
                direction: delta.signum(),
            }),
            _ => None,
        }
    }
}

pub struct Context<'a> {
    /// Canonical IDs from platform discovery. None means syntax-only parsing.
    pub installed: Option<&'a [&'a str]>,
    pub supports: fn(&Action) -> bool,
    pub target: &'a str,
    pub now: Duration,
    pub scroll: Option<&'a ScrollMemory>,
    pub platform: &'a str,
}

impl Default for Context<'_> {
    fn default() -> Self {
        Self {
            installed: None,
            supports: |_| true,
            target: "",
            now: Duration::ZERO,
            scroll: None,
            platform: std::env::consts::OS,
        }
    }
}

pub fn parse(text: &str) -> Result<Option<Action>, String> {
    parse_with_context(text, &language(), &Context::default())
}

pub(super) fn language() -> String {
    static LANGUAGE: std::sync::LazyLock<String> =
        std::sync::LazyLock::new(|| super::configured_language(false));
    LANGUAGE.clone()
}

pub fn parse_with_context(
    text: &str,
    locale: &str,
    context: &Context<'_>,
) -> Result<Option<Action>, String> {
    let Some(mut action) = recognize(text, locale, context)? else {
        return Ok(None);
    };
    action.validate()?;
    if let Action::Open { text } = &action
        && context
            .installed
            .is_some_and(|apps| !apps.contains(&text.as_str()))
    {
        return Err("Application is not installed.".into());
    }
    if !(context.supports)(&action) {
        return Err("Unsupported action.".into());
    }
    Ok(Some(action))
}

/// Completion only shortens the speech pause. It never authorizes execution.
pub fn complete(text: &str, locale: &str, context: &Context<'_>) -> bool {
    match parse_with_context(text, locale, context) {
        Ok(Some(Action::Scroll { .. } | Action::Open { .. } | Action::CopyRegion { .. })) => true,
        Ok(Some(Action::Press { text: key })) => {
            !spoken(without_prefix(text)).starts_with("press ")
                || matches!(
                    key.as_str(),
                    "pageup" | "pagedown" | "home" | "end" | "up" | "down" | "right" | "left"
                )
        }
        _ => false,
    }
}

pub(super) fn without_prefix(input: &str) -> &str {
    static PREFIX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^\s*(?:(?:hey,?\s+)?(?:mage|open\s*sky),?\s+)?(?:please,?\s+)?(?:(?:can|could)\s+you\s+)?(?:please,?\s+)?").unwrap()
    });
    &input[PREFIX.find(input).unwrap().end()..]
}

fn spoken(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn trim_politeness(text: &str) -> &str {
    let text = text.trim_end_matches(['.', '!', '?']).trim_end();
    text.strip_suffix(", please")
        .or_else(|| text.strip_suffix(" please"))
        .unwrap_or(text)
}

fn supports_chinese(locale: &str) -> bool {
    matches!(
        locale,
        "auto" | "zh" | "zh-Hans" | "zh-Hant" | "zh-CN" | "zh-TW"
    )
}

fn point_target(input: &str, locale: &str) -> Option<String> {
    static EN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:point (?:to|at)|highlight) (?:the )?(.{1,160}?)\s*[.?]?$").unwrap()
    });
    static ZH: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[请請]?指出(.{1,158})(按钮|按鈕)[。！？.!?]?$").unwrap());
    static COMPOUND: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"按钮|按鈕|指出|然后|然後|[，。！？、；,.!?;\p{Cc}\p{Cf}]").unwrap()
    });
    if let Some(captures) = EN.captures(input) {
        let label = &captures[1];
        return (!label.trim().is_empty() && label.encode_utf16().count() <= 96)
            .then(|| format!("point {label}"));
    }
    if !supports_chinese(locale) {
        return None;
    }
    let captures = ZH.captures(input)?;
    let button = captures[1].trim();
    (!button.is_empty() && button.encode_utf16().count() <= 94 && !COMPOUND.is_match(&captures[1]))
        .then(|| format!("point {button}{}", &captures[2]))
}

/// Route speech like typed requests without changing literal text or workflow values.
pub(crate) fn dispatch_text(input: &str) -> Cow<'_, str> {
    static KEYWORD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)^(?:dry run|follow text|serve text|delete recording|",
            r"portal (?:stream|record|bind|guard)|display|read|point|click|",
            r"drag|caption|local (?:plan|auto)|ask|follow|auto|transcribe|narrate|duplex|live|say|listen) ",
        ))
        .unwrap()
    });
    let raw = without_prefix(input);
    if let Some(point) = point_target(raw, &language()) {
        return Cow::Owned(point);
    }
    let spoken = raw.trim_end().to_ascii_lowercase();
    let command = trim_politeness(&spoken);
    if matches!(
        command,
        "help"
            | "setup"
            | "stop"
            | "pause"
            | "resume"
            | "displays"
            | "classify"
            | "caption"
            | "apps"
            | "audio-devices"
            | "diagnostics"
            | "retention"
            | "provider models"
            | "plan failures"
            | "observe"
            | "controls"
            | "show numbers"
            | "list recordings"
            | "portal probe"
            | "portal stream"
            | "portal bind"
            | "portal guard"
            | "list workflows"
    ) {
        return Cow::Owned(command.to_owned());
    }
    if let Some(keyword) = KEYWORD.find(raw) {
        let mut text = raw.to_owned();
        text[..keyword.end()].make_ascii_lowercase();
        return Cow::Owned(text);
    }
    Cow::Borrowed(input)
}

pub(super) fn request_text(input: &str) -> &str {
    let input = input.trim_start();
    let command = without_prefix(input.strip_prefix("target ").unwrap_or(input));
    if ["type ", "paste ", "label "].iter().any(|prefix| {
        command
            .get(..prefix.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
    }) {
        input
    } else {
        input.trim_end()
    }
}

fn recognize(input: &str, locale: &str, context: &Context<'_>) -> Result<Option<Action>, String> {
    let input = without_prefix(input);
    for prefix in ["type ", "paste ", "label "] {
        if input
            .get(..prefix.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
        {
            let text = input[prefix.len()..].to_owned();
            return Ok(Some(if prefix == "type " {
                Action::Type { text }
            } else if prefix == "paste " {
                Action::Paste { text }
            } else {
                Action::Label {
                    text,
                    x: 500.,
                    y: 400.,
                }
            }));
        }
    }
    if let Some(action) = phrasebook::lookup(input, locale) {
        return Ok(Some(action));
    }
    let raw = spoken(input);
    let text = trim_politeness(&raw);
    if supports_chinese(locale) {
        let chinese = text.trim_end_matches(['。', '！']);
        // Whisper shares the two scripts. Only match whole phrasebook commands.
        match chinese {
            "向下滚动" | "往下滚动" | "往下滚" | "下滑" | "向下滾動" | "往下滾動" | "向下捲動"
            | "往下捲動" => return Ok(Some(scroll(600))),
            "向上滚动" | "往上滚动" | "往上滚" | "上滑" | "向上滾動" | "往上滾動" | "向上捲動"
            | "往上捲動" => return Ok(Some(scroll(-600))),
            "打开计算器" | "打開計算器" | "打開計算機" | "開啟計算機" => {
                return Ok(Some(Action::Open {
                    text: "calculator".into(),
                }));
            }
            "打开浏览器" | "打開瀏覽器" | "開啟瀏覽器" => {
                return Ok(Some(Action::Open {
                    text: "browser".into(),
                }));
            }
            _ => (),
        }
        for prefix in ["打开", "打開", "开启", "開啟"] {
            if chinese
                .strip_prefix(prefix)
                .is_some_and(|name| matches!(name.trim(), "chrome" | "google chrome"))
            {
                return Ok(Some(Action::Open {
                    text: "chrome".into(),
                }));
            }
        }
        if let Some(key) = chinese
            .strip_prefix("按下向")
            .or_else(|| chinese.strip_prefix("按向"))
            .and_then(|s| s.strip_suffix(['键', '鍵']))
        {
            return Ok(match key {
                "上" => Some(press("up")),
                "下" => Some(press("down")),
                "左" => Some(press("left")),
                "右" => Some(press("right")),
                _ => None,
            });
        }
    }
    if let Some(key) = without_prefix(&raw).strip_prefix("press ") {
        // Try a literal punctuation key before stripping sentence punctuation.
        let mut action = press(key);
        if action.validate().is_ok() {
            return Ok(Some(action));
        }
    }
    if let Some(action) = shortcut(text, context.platform == "macos") {
        return Ok(Some(action));
    }
    let (verb, arg) = text.split_once(' ').unwrap_or((text, ""));
    if arg.is_empty()
        && matches!(
            verb,
            "open" | "press" | "type" | "label" | "record" | "scroll" | "wait"
        )
    {
        return Err("Missing command argument.".into());
    }
    Ok(Some(match verb {
        "drag" => {
            let mut parts = arg.split_whitespace();
            let mut number = || {
                parts
                    .next()
                    .and_then(|n| n.parse::<f64>().ok())
                    .ok_or("Use drag X Y END_X END_Y.")
            };
            let action = Action::Drag {
                x: number()?,
                y: number()?,
                to_x: number()?,
                to_y: number()?,
            };
            if parts.next().is_some() {
                return Err("Unexpected text after drag coordinates.".into());
            }
            action
        }
        "open" => {
            let name = arg.strip_prefix("up ").unwrap_or(arg);
            let name = name
                .strip_prefix("my ")
                .or_else(|| name.strip_prefix("the "))
                .unwrap_or(name);
            let base = name
                .strip_suffix(" app")
                .or_else(|| name.strip_suffix(" folder"))
                .unwrap_or(name);
            let id = app_id(base).ok_or("Unsupported application.")?;
            if (name.ends_with(" app") && FOLDERS.contains(&id))
                || (name.ends_with(" folder") && !FOLDERS.contains(&id))
            {
                return Err("Wrong application or folder kind.".into());
            }
            Action::Open { text: id.into() }
        }
        "press" => {
            let arrow = arg.strip_prefix("the ").unwrap_or(arg);
            match arrow
                .strip_suffix(" arrow key")
                .or_else(|| arrow.strip_suffix(" arrow"))
            {
                Some(key @ ("up" | "down" | "left" | "right")) => press(key),
                _ => press(arg),
            }
        }
        "record" => {
            let webm = arg.strip_prefix("webm ");
            let arg = webm.unwrap_or(arg);
            let amount = arg
                .strip_suffix(" seconds")
                .or_else(|| arg.strip_suffix(" second"))
                .unwrap_or(arg);
            let seconds = amount.parse().map_err(|_| "Expected whole seconds.")?;
            if webm.is_some() {
                Action::RecordWebm { seconds }
            } else {
                Action::Record { seconds }
            }
        }
        "wait" => {
            let amount = arg
                .strip_suffix("ms")
                .ok_or("Expected milliseconds (ms).")?;
            Action::Wait {
                ms: amount
                    .trim_end()
                    .parse()
                    .map_err(|_| "Expected whole milliseconds.")?,
            }
        }
        "scroll" if !matches!(arg, "a little more" | "a bit more" | "a little bit more") => {
            let (direction, amount) = arg.split_once(' ').unwrap_or((arg, ""));
            let magnitude = match amount {
                "" | "more" | "again" => 600,
                "a bit" | "a bit more" | "a little" | "a little more" | "a little bit"
                | "a little bit more" => 200,
                digits if digits.bytes().all(|c| c.is_ascii_digit()) => digits
                    .parse::<i32>()
                    .map_err(|_| "Invalid scroll amount.")?,
                _ => return Err("Invalid scroll amount.".into()),
            };
            scroll(match direction {
                "up" => -magnitude,
                "down" => magnitude,
                _ => return Err("Invalid scroll direction.".into()),
            })
        }
        _ if matches!(
            text.strip_prefix("scroll ").unwrap_or(text),
            "a little more" | "a bit more" | "a little bit more"
        ) || (supports_chinese(locale)
            && matches!(
                text.trim_end_matches(['。', '！']),
                "再滚动一点" | "再滾動一點" | "再捲動一點"
            )) =>
        {
            let memory = context
                .scroll
                .filter(|m| {
                    m.target == context.target
                        && context
                            .now
                            .checked_sub(m.at)
                            .is_some_and(|age| age < Duration::from_secs(15))
                })
                .ok_or("No recent scroll on this target.")?;
            scroll(200 * memory.direction)
        }
        _ => return Ok(None),
    }))
}

fn press(key: &str) -> Action {
    Action::Press { text: key.into() }
}

fn scroll(delta: i32) -> Action {
    Action::Scroll {
        x: None,
        y: None,
        delta,
    }
}

fn shortcut(text: &str, mac: bool) -> Option<Action> {
    let relative = text
        .strip_prefix("go to ")
        .or_else(|| text.strip_prefix("switch to "))
        .unwrap_or(text);
    if let Some(n) = relative.strip_prefix("tab ")
        && matches!(n.as_bytes(), [b'1'..=b'9'])
    {
        return Some(press(&format!("primary+{n}")));
    }
    match relative.strip_prefix("the ").unwrap_or(relative) {
        "next tab" => return Some(press("ctrl+tab")),
        "previous tab" => return Some(press("ctrl+shift+tab")),
        "last tab" => return Some(press("primary+9")),
        _ => (),
    }
    let platform = |apple, other| if mac { apple } else { other };
    Some(press(match text {
        "click" => return Some(Action::Click { x: None, y: None }),
        "double click" | "double-click" => return Some(Action::DoubleClick { x: None, y: None }),
        "right click" | "right-click" => return Some(Action::RightClick { x: None, y: None }),
        "screenshot" | "take a screenshot" | "copy a screenshot" => {
            return Some(Action::CopyRegion {
                x: 0.,
                y: 0.,
                width: 1000.,
                height: 1000.,
            });
        }
        "new tab" | "open a new tab" | "open new tab" => "primary+t",
        "reopen closed tab" | "reopen the last tab" => "primary+shift+t",
        "address bar" | "select the address bar" | "focus the address bar" => "primary+l",
        "find on page" | "find on this page" => "primary+f",
        "zoom in" => "primary+=",
        "zoom out" => "primary+-",
        "reset zoom" | "actual size" => "primary+0",
        "page down" => "pagedown",
        "page up" => "pageup",
        "select all" => "primary+a",
        "copy selection" | "copy the selection" | "copy selected text" => "primary+c",
        "bold the selection" | "bold selected text" => "primary+b",
        "italicize the selection" | "italicize selected text" => "primary+i",
        "underline the selection" | "underline selected text" => "primary+u",
        "go back" => platform("primary+[", "alt+left"),
        "go forward" => platform("primary+]", "alt+right"),
        "switch apps" => platform("primary+tab", "alt+tab"),
        "scroll to the top" => platform("primary+up", "ctrl+home"),
        "scroll to the bottom" => platform("primary+down", "ctrl+end"),
        "start of line" => platform("primary+left", "home"),
        "end of line" => platform("primary+right", "end"),
        "select to the start of the line" => platform("primary+shift+left", "shift+home"),
        "select to the end of the line" => platform("primary+shift+right", "shift+end"),
        "select previous word" => platform("alt+shift+left", "ctrl+shift+left"),
        "select next word" => platform("alt+shift+right", "ctrl+shift+right"),
        _ => return None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointing_stays_read_only_and_preserves_labels_and_literals() {
        for (input, expected) in [
            ("Point to the Save button.", "point Save button"),
            ("point at Next?", "point Next"),
            ("highlight CTRL+Z", "point CTRL+Z"),
            ("请指出继续按钮。", "point 继续按钮"),
            ("請指出儲存按鈕！", "point 儲存按鈕"),
        ] {
            assert_eq!(point_target(input, "auto").as_deref(), Some(expected));
        }
        assert_eq!(dispatch_text("please highlight Save"), "point Save");
        assert_eq!(
            dispatch_text("type point to the Save button."),
            "type point to the Save button."
        );
        assert_eq!(point_target("指出继续按钮", "en"), None);
        for invalid in [
            "指出按钮",
            "指出保存按钮然后指出退出按钮",
            "指出保存\u{200d}按钮",
            "highlight ",
        ] {
            assert_eq!(point_target(invalid, "auto"), None);
        }
        assert_eq!(
            point_target(&format!("highlight {}", "😀".repeat(49)), "auto"),
            None
        );
    }

    #[test]
    fn speech_routes_commands_without_rewriting_their_arguments() {
        for input in [
            "Help",
            "HELP!",
            "Hey, Mage could you help, please?",
            "Open Sky, Help.",
        ] {
            assert_eq!(dispatch_text(input), "help", "{input}");
        }
        assert_eq!(dispatch_text("Show Numbers."), "show numbers");
        assert_eq!(dispatch_text("Transcribe 3"), "transcribe 3");
        assert_eq!(
            dispatch_text("Please Ask Where Is Foo?"),
            "ask Where Is Foo?"
        );
        assert_eq!(dispatch_text("Follow Text MiXeD!"), "follow text MiXeD!");
        assert_eq!(dispatch_text("Helpful."), "Helpful.");
        assert_eq!(dispatch_text("Type Stop!"), "Type Stop!");
        assert_eq!(dispatch_text("Hey Mage, stop."), "stop");
    }

    #[test]
    fn greeting_variants_keep_literals_and_match_complete_words() {
        for prefix in [
            "Hey, MAGE ",
            "Hey, Open Sky, ",
            "Opensky ",
            "Hey  Mage,  please, could you ",
        ] {
            let input = format!("{prefix}Press Enter!");
            assert_eq!(
                parse(&input).unwrap(),
                parse("press enter").unwrap(),
                "{input}"
            );
            let input = format!("{prefix}Type MiXeD, please!  ");
            assert_eq!(
                parse(request_text(&input)).unwrap(),
                Some(Action::Type {
                    text: "MiXeD, please!  ".into(),
                })
            );
        }
        for text in [
            "Magecraft press enter",
            "Open skyline press enter",
            "Hey, press enter",
        ] {
            assert_eq!(without_prefix(text), text);
            assert!(!matches!(parse(text), Ok(Some(_))), "{text}");
        }
    }

    #[test]
    fn offline_opensky_literal_catalogue() {
        let mut seen = std::collections::HashSet::new();
        for line in include_str!("fixtures/opensky-shortcuts.txt").lines() {
            if line.starts_with('#') {
                continue;
            }
            let mut fields = line.split('|');
            let phrase = fields.next().unwrap();
            let chord = fields.next().unwrap();
            let mac = fields.next().unwrap_or(chord);
            assert!(fields.next().is_none() && seen.insert(phrase));
            for platform in ["linux", "windows", "macos"] {
                let context = Context {
                    platform,
                    ..Context::default()
                };
                let expected = if platform == "macos" { mac } else { chord };
                assert_eq!(
                    parse_with_context(phrase, "en", &context),
                    Ok(Some(press(expected))),
                    "{phrase} on {platform}"
                );
                assert!(complete(phrase, "en", &context));
                assert_eq!(
                    parse_with_context(&format!("don't {phrase}"), "en", &context),
                    Ok(None)
                );
            }
        }
        assert_eq!(seen.len(), 40);
    }

    #[test]
    fn literal_payload_and_shortcut_grammar() {
        assert_eq!(
            parse("  TYPE  AbC\n世界!  "),
            Ok(Some(Action::Type {
                text: " AbC\n世界!  ".into()
            }))
        );
        for (input, key) in [
            ("Press primary+.", "primary+."),
            (
                "please press control shift Page Down!",
                "ctrl+shift+pagedown",
            ),
            ("press Command + Option + Esc", "primary+alt+escape"),
            ("press the right arrow key", "right"),
            ("switch to tab 8", "primary+8"),
            ("open a new tab", "primary+t"),
        ] {
            assert_eq!(parse(input), Ok(Some(press(key))), "{input}");
        }
        for input in [
            "type ",
            "label \n",
            "open",
            "press",
            "press ctrl++a",
            "press +delete",
            "press ctrl+a+",
            "press ctrl+control+a",
            "press a and enter",
            "press ctrl",
            "record 0",
            "record 1.5",
            "scroll down 3001",
        ] {
            assert!(parse(input).is_err(), "{input}");
        }
        assert_eq!(parse("don't press enter"), Ok(None));
    }

    #[test]
    fn catalogue_and_locale_are_explicit() {
        let ctx = Context {
            installed: Some(&["chrome"]),
            ..Context::default()
        };
        let chrome = Action::Open {
            text: "chrome".into(),
        };
        assert_eq!(
            parse_with_context("Could you open the Google Chrome app?", "en", &ctx),
            Ok(Some(chrome.clone()))
        );
        assert_eq!(
            parse_with_context("打開 Chrome。", "zh-Hant", &ctx),
            Ok(Some(chrome))
        );
        assert_eq!(parse_with_context("打開 Chrome。", "en", &ctx), Ok(None));
        assert_eq!(parse("按下向左鍵！"), Ok(Some(press("left"))));
        assert_eq!(parse("请不要按下向左鍵"), Ok(None));
        assert_eq!(parse("打开 Chrome 并退出"), Ok(None));
        for input in [
            "open mail",
            "open /usr/bin/chrome",
            "open chrome; exit",
            "open chrome folder",
            "open terminal",
        ] {
            assert!(parse_with_context(input, "auto", &ctx).is_err(), "{input}");
        }
        let denied = Context {
            supports: |_| false,
            ..ctx
        };
        assert!(parse_with_context("click", "auto", &denied).is_err());
        assert!(!complete("open chrome", "auto", &denied));
        assert!(!complete("type hello", "auto", &denied));
    }

    #[test]
    fn common_commands_and_completion_are_platform_aware() {
        let mac = Context {
            platform: "macos",
            ..Context::default()
        };
        let other = Context {
            platform: "linux",
            ..Context::default()
        };
        for (text, apple, linux) in [
            ("switch apps", "primary+tab", "alt+tab"),
            ("go back", "primary+[", "alt+left"),
            ("scroll to the bottom", "primary+down", "ctrl+end"),
            ("select next word", "alt+shift+right", "ctrl+shift+right"),
        ] {
            assert_eq!(parse_with_context(text, "en", &mac), Ok(Some(press(apple))));
            assert_eq!(
                parse_with_context(text, "en", &other),
                Ok(Some(press(linux)))
            );
        }
        for text in [
            "screenshot",
            "open downloads",
            "scroll down",
            "press page down",
            "zoom in",
        ] {
            assert!(complete(text, "en", &mac), "{text}");
        }
        for text in [
            "click",
            "type hi",
            "label hi",
            "press a",
            "wait 500 ms",
            "record 5 seconds",
            "unknown",
        ] {
            assert!(!complete(text, "en", &mac), "{text}");
        }
        assert_eq!(parse("wait 500 ms"), Ok(Some(Action::Wait { ms: 500 })));
        assert_eq!(
            parse("record 15 seconds"),
            Ok(Some(Action::Record { seconds: 15 }))
        );
        #[cfg(feature = "assist-webm")]
        assert_eq!(
            parse("record webm 3 seconds"),
            Ok(Some(Action::RecordWebm { seconds: 3 }))
        );
        assert_eq!(parse("scroll up a bit"), Ok(Some(scroll(-200))));
        assert_eq!(parse("scroll down 3000"), Ok(Some(scroll(3000))));
        assert_eq!(
            parse("paste 日本 "),
            Ok(Some(Action::Paste {
                text: "日本 ".into()
            }))
        );
        assert!(!complete("paste text", "auto", &Context::default()));
        assert!(serde_json::from_str::<Action>(r#"{"action":"paste","text":"x"}"#).is_err());
        assert!(matches!(
            parse("drag 5 10 15 20"),
            Ok(Some(Action::Drag { .. }))
        ));
        for bad in [
            "drag 1 2 3",
            "drag 1 2 3 4 now",
            "drag 5 6 5 6",
            "drag 1 2 3 1001",
        ] {
            assert!(parse(bad).is_err());
        }
    }

    #[test]
    fn follow_up_requires_a_recent_success_on_this_target() {
        let at = Duration::from_secs(1);
        let memory = ScrollMemory::after_success(&scroll(-600), "window", at).unwrap();
        let mut ctx = Context {
            scroll: Some(&memory),
            target: "window",
            now: at + Duration::from_millis(14999),
            ..Context::default()
        };
        let more = |ctx: &Context<'_>| parse_with_context("a little more.", "en", ctx);
        assert_eq!(more(&ctx), Ok(Some(scroll(-200))));
        for (phrase, locale) in [
            ("Please scroll a bit more!", "en"),
            ("scroll a little more", "en"),
            ("scroll a little bit more", "en"),
            ("再滚动一点。", "zh-CN"),
            ("再滾動一點", "zh-TW"),
            ("再捲動一點！ ", "zh-Hant"),
            ("再滚动一点", "auto"),
        ] {
            assert_eq!(parse_with_context(phrase, locale, &ctx), more(&ctx));
        }
        for (phrase, locale) in [
            ("再滚动一点", "ja"),
            ("再捲動一點", "yue"),
            ("不要再滚动一点", "zh"),
            ("再滚动一点然后点击", "zh-Hans"),
            ("再一點", "zh-Hant"),
        ] {
            assert_eq!(parse_with_context(phrase, locale, &ctx), Ok(None));
        }
        ctx.target = "other";
        assert!(more(&ctx).is_err());
        assert!(parse_with_context("scroll a little more", "en", &ctx).is_err());
        assert!(parse_with_context("再滚动一点", "zh-CN", &ctx).is_err());
        ctx.target = "window";
        ctx.now += Duration::from_millis(1);
        assert!(more(&ctx).is_err());
        ctx.now = Duration::ZERO;
        assert!(more(&ctx).is_err());
        assert!(ScrollMemory::after_success(&scroll(0), "window", at).is_none());
        assert!(parse("a little more").is_err());
    }
}
