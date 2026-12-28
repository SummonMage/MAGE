//! Goal mode: `/goal <objective>` (or `mage run --goal`) keeps the agent working until
//! the objective is met. After each turn a judge (the provider's small model, as for
//! titles) reads the objective and the latest turn and says whether it's done; if not,
//! its instruction starts the next turn. Desktop continuous goals skip the judge
//! and treat each final answer as a checkpoint. Both modes have a turn cap.

use crate::agent::TurnConfig;
use crate::providers::{ChatRequest, Effort, Message, Part, Role};

/// Turns a goal may take unless told otherwise.
pub const DEFAULT_MAX_TURNS: u32 = 10;

/// An objective being worked toward.
#[derive(Clone, Debug, PartialEq)]
pub struct Goal {
    pub objective: String,
    pub continuous: bool,
    /// Turns taken so far.
    pub turns: u32,
    pub max_turns: u32,
    pub paused: bool,
}

impl Goal {
    /// `max_turns`: the `goal_max_turns` setting (`None`: the default, 10).
    pub fn new(objective: &str, max_turns: Option<u32>) -> Goal {
        Goal {
            objective: objective.trim().to_owned(),
            continuous: false,
            turns: 0,
            max_turns: max_turns.unwrap_or(DEFAULT_MAX_TURNS).max(1),
            paused: false,
        }
    }

    /// The first prompt for it.
    pub fn first_prompt(&self) -> String {
        if self.continuous {
            return self.continuous_prompt();
        }
        format!(
            "Your goal: {}\n\nWork toward it until it's fully done and checked (run the tests or \
             whatever shows it works). When it's done, say so plainly.",
            self.objective
        )
    }

    fn continuous_prompt(&self) -> String {
        format!(
            "Your continuous goal: {}\n\nTreat your final answer as a checkpoint, not the end \
             of the job. Use tools to make and verify meaningful progress on this pass, then \
             report what you checked and what to try next. On subsequent passes, build on the \
             previous checkpoint and try a new useful step rather than repeating completed \
             work. MAGE will start the next pass automatically. If you cannot make further \
             useful progress without the user, end your checkpoint with a standalone line \
             `GOAL_BLOCKED: <specific decision, access, or information needed>`. Do not use \
             that marker merely because one approach failed.",
            self.objective
        )
    }

    pub fn pause_after_checkpoint(
        &mut self,
        history: &[Message],
        interrupted: bool,
        failed: bool,
    ) -> Option<String> {
        let reason = if interrupted {
            "the pass was interrupted".into()
        } else if failed {
            "the pass failed; see the error above".into()
        } else {
            checkpoint_blocker(history)?
        };
        self.paused = true;
        Some(format!(
            "Continuous goal paused: {reason}. Use /goal resume to continue."
        ))
    }
}

/// A continuous checkpoint can pause the loop without a separate judge request.
pub fn checkpoint_blocker(history: &[Message]) -> Option<String> {
    let message = history.last().filter(|m| m.role == Role::Assistant)?;
    let text = message.text();
    let reason = text
        .trim_end()
        .lines()
        .last()?
        .trim()
        .strip_prefix("GOAL_BLOCKED:")?
        .trim();
    (!reason.is_empty()).then(|| reason.to_owned())
}

/// What the judge decided.
#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    Done(String),
    /// Not yet: the instruction for the next turn.
    Continue(String),
    /// Only the user can unblock it (a decision, access, information).
    Blocked(String),
}

const JUDGE: &str = "You check whether a coding agent has reached its goal. You get the goal \
and the agent's latest turn (what it was asked, the tools it ran with the start of their \
results, and its final message). Reply with JSON only, one of:
{\"done\": true, \"reason\": \"<what shows it's done>\"}
{\"done\": false, \"next\": \"<the instruction for the agent's next turn>\"}
{\"blocked\": true, \"reason\": \"<what only the user can provide>\"}
Done means the whole goal is met and checked (tests run and passing where that applies), \
not that the agent says it is. The next instruction is specific: what's left, what failed, \
what to check. Blocked is only for what the agent can't do itself: a decision that's the \
user's, missing access or information.";

/// The latest turn as text for the judge: from the last user prompt (not tool results)
/// to the end, at most `limit` characters (the end kept).
fn latest_turn(history: &[Message], limit: usize) -> String {
    let start = history
        .iter()
        .rposition(|m| {
            m.role == Role::User
                && m.parts.iter().any(|p| matches!(p, Part::Text { .. }))
                && !m.parts.iter().any(|p| matches!(p, Part::ToolResult { .. }))
        })
        .unwrap_or(0);
    let mut out = String::new();
    for message in &history[start..] {
        for part in &message.parts {
            match part {
                Part::Text { text } | Part::PhasedText { text, .. } if !text.trim().is_empty() => {
                    let who = if message.role == Role::User {
                        "USER"
                    } else {
                        "AGENT"
                    };
                    out.push_str(&format!("{who}: {}\n", text.trim()));
                }
                Part::ToolUse { name, input, .. } => {
                    out.push_str(&format!("TOOL: {}\n", crate::tools::title(name, input)));
                }
                Part::ToolResult {
                    content, is_error, ..
                } => {
                    let head: String = content.lines().take(6).collect::<Vec<_>>().join("\n");
                    let head: String = head.chars().take(600).collect();
                    out.push_str(&format!(
                        "{}: {head}\n",
                        if *is_error { "ERROR" } else { "RESULT" }
                    ));
                }
                _ => {}
            }
        }
    }
    if out.len() > limit {
        let cut = out.len() - limit;
        let cut = (cut..out.len())
            .find(|&i| out.is_char_boundary(i))
            .unwrap_or(cut);
        out = format!("…{}", &out[cut..]);
    }
    out
}

/// Reads the judge's reply. A reply that isn't the JSON asked for counts as
/// "continue", with a general instruction.
pub fn parse(reply: &str) -> Verdict {
    let json = reply
        .find('{')
        .and_then(|start| reply.rfind('}').map(|end| &reply[start..=end]))
        .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok());
    let Some(json) = json else {
        return Verdict::Continue("Keep working toward the goal, and check your work.".into());
    };
    let text = |key: &str| json[key].as_str().unwrap_or_default().trim().to_owned();
    if json["blocked"] == true {
        Verdict::Blocked(text("reason"))
    } else if json["done"] == true {
        Verdict::Done(text("reason"))
    } else {
        let next = text("next");
        Verdict::Continue(if next.is_empty() {
            "Keep working toward the goal, and check your work.".into()
        } else {
            next
        })
    }
}

/// Asks the judge about the latest turn. Returns the verdict and what the request used.
pub async fn judge(
    config: &TurnConfig,
    objective: &str,
    history: &[Message],
    session: &str,
) -> anyhow::Result<Verdict> {
    config.budget.bind(session);
    let (model_ref, endpoint, model) = crate::title::pick_model(config);
    let messages = [Message::user_text(format!(
        "<goal>\n{objective}\n</goal>\n\n<latest_turn>\n{}\n</latest_turn>",
        latest_turn(history, 12_000)
    ))];
    let http = crate::workspace::http_client().unwrap_or_default();
    let mut sink = |_| {};
    let completion = endpoint
        .complete(
            &http,
            ChatRequest {
                budget: Some(&config.budget),
                model: &model,
                system: JUDGE,
                messages: &messages,
                tools: &[],
                effort: Effort::Low,
                max_tokens: 4_000,
                compaction: false,
                clear_tool_results_at: None,
                web_search: false,
                sampling: Default::default(),
            },
            &mut sink,
        )
        .await?;
    let caps = config
        .subagents
        .as_ref()
        .map(|env| env.registry.caps(&model_ref))
        .unwrap_or(config.caps);
    let cost = caps.cost(&completion.usage);
    crate::usage::get().record(
        session,
        &config.policy.root.display().to_string(),
        &model_ref,
        &completion.usage,
        cost,
    );
    Ok(parse(&completion.message.text()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continuous_checkpoints_only_pause_on_a_final_blocker_or_failed_pass() {
        let mut goal = Goal::new("Improve the benchmark", Some(3));
        goal.continuous = true;
        assert!(goal.first_prompt().contains("GOAL_BLOCKED:"));
        let reply = |text: &str| Message {
            role: Role::Assistant,
            parts: vec![Part::Text { text: text.into() }],
        };
        for text in [
            "First improvement measured. Next: try batching.",
            "GOAL_BLOCKED: one idea failed\nI'll try a different approach.",
            "GOAL_BLOCKED: ",
        ] {
            assert!(
                goal.pause_after_checkpoint(&[reply(text)], false, false)
                    .is_none()
            );
            assert!(!goal.paused);
        }
        let history = [reply("Checkpoint.\nGOAL_BLOCKED: need a fixture\n")];
        assert!(
            goal.pause_after_checkpoint(&history, false, false)
                .unwrap()
                .contains("need a fixture")
        );
        assert!(goal.paused);
        assert!(checkpoint_blocker(&[history[0].clone(), Message::user_text("Go on")]).is_none());
        assert!(
            goal.pause_after_checkpoint(&[], true, false)
                .unwrap()
                .contains("interrupted")
        );
        assert!(
            goal.pause_after_checkpoint(&[], false, true)
                .unwrap()
                .contains("failed")
        );
    }

    #[test]
    fn verdicts_from_replies() {
        assert_eq!(
            parse(r#"{"done": true, "reason": "tests pass"}"#),
            Verdict::Done("tests pass".into())
        );
        assert_eq!(
            parse(
                "Sure.\n```json\n{\"done\": false, \"next\": \"Fix the failing test in a.rs\"}\n```"
            ),
            Verdict::Continue("Fix the failing test in a.rs".into())
        );
        assert_eq!(
            parse(r#"{"blocked": true, "reason": "needs the API key"}"#),
            Verdict::Blocked("needs the API key".into())
        );
        assert!(matches!(parse("no json here"), Verdict::Continue(_)));
    }

    #[test]
    fn the_judge_sees_the_latest_turn_only() {
        let history = vec![
            Message::user_text("old request"),
            Message {
                role: Role::Assistant,
                parts: vec![Part::Text {
                    text: "old answer".into(),
                }],
            },
            Message::user_text("new request"),
            Message {
                role: Role::Assistant,
                parts: vec![Part::ToolUse {
                    id: "t".into(),
                    name: "bash".into(),
                    input: serde_json::json!({"command": "cargo test"}),
                }],
            },
            Message {
                role: Role::User,
                parts: vec![Part::ToolResult {
                    id: "t".into(),
                    content: "test result: ok".into(),
                    is_error: false,
                }],
            },
            Message {
                role: Role::Assistant,
                parts: vec![Part::Text {
                    text: "All done.".into(),
                }],
            },
        ];
        let turn = latest_turn(&history, 10_000);
        assert!(!turn.contains("old request"));
        assert!(turn.starts_with("USER: new request"));
        assert!(turn.contains("TOOL: $ cargo test") && turn.contains("RESULT: test result: ok"));
        assert!(turn.ends_with("AGENT: All done.\n"));
    }
}
