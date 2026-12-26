use super::{spoken, supports_chinese, trim_politeness, without_prefix};
use crate::assist::targeting::NUMBER_LIMIT;
use std::sync::LazyLock;

#[derive(Debug, PartialEq, Eq)]
pub(in crate::assist) enum NumberCommand {
    Show,
    Hide,
    Pick(usize),
    Invalid,
}

static ENGLISH: LazyLock<Vec<String>> = LazyLock::new(|| {
    let mut words = "zero one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen seventeen eighteen nineteen"
        .split_whitespace()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    for tens in ["twenty", "thirty", "forty"] {
        words.push(tens.into());
        for i in 1..10 {
            words.push(format!("{tens} {}", words[i]));
        }
    }
    words
});

static CHINESE: LazyLock<Vec<String>> = LazyLock::new(|| {
    let mut words = "零一二三四五六七八九"
        .chars()
        .map(|c| c.to_string())
        .collect::<Vec<_>>();
    for tens in ["十", "二十", "三十", "四十"] {
        words.push(tens.into());
        for i in 1..10 {
            words.push(format!("{tens}{}", words[i]));
        }
    }
    words
});

fn selection(value: &str, words: &[String]) -> NumberCommand {
    let index = if (1..=2).contains(&value.len())
        && !value.starts_with('0')
        && value.bytes().all(|b| b.is_ascii_digit())
    {
        value.parse().ok()
    } else {
        words.iter().position(|word| word == value)
    };
    match index {
        Some(n @ 1..=NUMBER_LIMIT) => NumberCommand::Pick(n),
        _ => NumberCommand::Invalid,
    }
}

/// Reserve malformed choices locally. An extra clause or an expired number must
/// never turn into a named click, even when an application has a matching label.
pub(in crate::assist) fn number_command(
    input: &str,
    active: bool,
    locale: &str,
) -> Option<NumberCommand> {
    use NumberCommand::*;
    let raw = without_prefix(input).trim();
    if supports_chinese(locale) {
        let phrase = raw.strip_suffix(['。', '！', '.', '!']).unwrap_or(raw);
        match phrase {
            "显示编号" | "顯示編號" => return Some(Show),
            "隐藏编号" | "隱藏編號" => return Some(Hide),
            _ => {}
        }
        if let Some(value) = phrase
            .strip_prefix("点击编号")
            .or_else(|| phrase.strip_prefix("點擊編號"))
        {
            return Some(selection(value.trim_start_matches(' '), &CHINESE));
        }
        if active && (phrase.starts_with("点击") || phrase.starts_with("點擊")) {
            return Some(Invalid);
        }
    }
    let normalized = spoken(raw);
    let text = trim_politeness(&normalized);
    match text {
        "show numbers" | "show the numbers" => return Some(Show),
        "hide numbers" | "hide the numbers" => return Some(Hide),
        "click" if active => return Some(Invalid),
        _ => {}
    }
    let target = text.strip_prefix("click ")?;
    let value = target
        .strip_prefix("number ")
        .unwrap_or(target)
        .replace('-', " ");
    let pick = selection(&value, &ENGLISH);
    let first = target
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .next()?;
    let digits = target.strip_prefix(['+', '-', '#']).unwrap_or(target);
    (active
        || pick != Invalid
        || digits.as_bytes().first().is_some_and(u8::is_ascii_digit)
        || matches!(
            first,
            "number" | "fifty" | "sixty" | "seventy" | "eighty" | "ninety"
        )
        || ENGLISH.iter().any(|word| word == first))
    .then_some(pick)
}

#[cfg(test)]
mod tests {
    use super::{NumberCommand::*, *};

    #[test]
    fn localized_numbers_use_the_same_range_as_the_overlay() {
        for i in 1..=NUMBER_LIMIT {
            for text in [
                format!("click {i}"),
                format!("click number {}", ENGLISH[i]),
                format!("Click {}!", ENGLISH[i].replace(' ', "-")),
                format!("点击编号{}。", CHINESE[i]),
                format!("點擊編號 {i}"),
            ] {
                assert_eq!(
                    number_command(&text, false, "auto"),
                    Some(Pick(i)),
                    "{text}"
                );
            }
        }
        assert_eq!(
            number_command("Click number twenty-one, please.", false, "auto"),
            Some(Pick(21))
        );
        for text in [
            "Please show the numbers.",
            "Hey Opensky, please show numbers.",
            "显示编号",
            "顯示編號！",
        ] {
            assert_eq!(number_command(text, false, "auto"), Some(Show));
        }
        for text in ["Hide the numbers", "隐藏编号", "隱藏編號"] {
            assert_eq!(number_command(text, true, "auto"), Some(Hide));
        }
        assert_eq!(number_command("点击编号二", true, "en"), None);
    }

    #[test]
    fn malformed_or_ambiguous_choices_never_become_named_clicks() {
        for text in [
            "click 7 and scroll",
            "click 0",
            "click 07",
            "click +7",
            "click #7",
            "click 4.5",
            "click 999",
            "click number",
            "click number five twice",
            "click forty-nine",
            "click fifty",
            "点击编号",
            "點擊編號零",
            "点击编号02",
            "點擊編號四十九",
            "点击编号2.5",
            "點擊編號二再捲動",
        ] {
            assert_eq!(number_command(text, false, "auto"), Some(Invalid), "{text}");
        }
        for text in ["click", "click the Save button", "点击保存"] {
            assert_eq!(number_command(text, false, "auto"), None);
            assert_eq!(number_command(text, true, "auto"), Some(Invalid));
        }
        for text in [
            "type click 7",
            "label show numbers",
            "show page numbers",
            "不要点击编号二",
        ] {
            assert_eq!(number_command(text, true, "auto"), None);
        }
    }
}
