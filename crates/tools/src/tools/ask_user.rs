//! `ask_user`: put one to four multiple-choice questions to the human through
//! [`crate::user::UserOperations::ask`], block until they answer, and hand the answers back as the
//! tool result. Appended to [`crate::catalog::catalog`] last, unconditionally.
//!
//! Peers: codex's `request_user_input` handler (`codex-rs/core/src/tools/handlers/
//! request_user_input.rs`) and opencode's `question` tool (`packages/opencode/src/tool/question.ts`)
//! both park the turn on a human's answer. claude-code's `AskUserQuestion` is the schema the limits
//! below come from. Where this tool differs from those: every way a question can end WITHOUT an
//! answer is `Ok` and has its own words (a dismissal, nobody attached, a timeout, a cancel), because
//! the model's next move differs for each, and the tool is never a `ToolFailure` for any of them —
//! only malformed arguments are.
//!
//! **No policy lives here.** Whether the call may run (it always may: asking the human needs no
//! approval from the human) is `core`'s `AllowlistPolicy`; whether anybody is there to hear it is
//! the implementation behind the seam. A child session is never offered the tool at all (`server`
//! leaves it out of a child's tool list: a child cannot reach a human, subagents.md §5.3).
//!
//! ## The harness's own words are plain ASCII
//!
//! The description, the prompt snippet, every schema description, every refusal and four of the five
//! result bodies are ASCII only, the rule `websearch` states and its test enforces. One fixed string
//! is not: the separator in an answer that carries both picked options and typed text
//! (`SQLite — and keep it on disk`) is an em dash, because that is the body the brief for this tool
//! fixes. The text on either side of it is the human's.

use serde::Deserialize;

use crate::schema;
use crate::tool::{ResultView, Tool, ToolContext, ToolFailure, ToolOutput};
use crate::user::{Answer, AskOutcome, Question, QuestionOption};

/// `ask_user`: a zero-field unit struct, like the crate's other tools. The human is reached
/// through `ctx.user` at call time, never through a field on the tool.
pub struct AskUser;

// ---- Provenance ---------------------------------------------------------------------------------
//
// Every `pub const` below carries a `PROVENANCE:` comment, and `every_pub_const_has_a_provenance_
// comment` (this file's own test module) reads this file's source and fails if one is added
// without it — `webfetch.rs`'s mechanism, scoped to this module.

/// The name the model calls the tool by.
///
/// PROVENANCE: the T3a brief (coordinator, 2026-10-06). The peers' names are claude-code's
/// `AskUserQuestion`, opencode's `question` and codex's `request_user_input`; none was taken, since
/// this tool's arguments are not any of theirs.
pub const ASK_USER_TOOL_NAME: &str = "ask_user";

/// The most questions one call may put. At least one is required.
///
/// PROVENANCE: claude-code's `AskUserQuestion` schema, as the T3a brief states it (coordinator,
/// 2026-10-06): 1 to 4 questions.
pub const ASK_USER_MAX_QUESTIONS: usize = 4;

/// The fewest options a question may offer. A question with one option is not a choice, and the
/// human can always type their own answer anyway.
///
/// PROVENANCE: claude-code's `AskUserQuestion` schema, as the T3a brief states it: 2 to 4 options
/// per question.
pub const ASK_USER_MIN_OPTIONS: usize = 2;

/// The most options a question may offer.
///
/// PROVENANCE: claude-code's `AskUserQuestion` schema, as the T3a brief states it: 2 to 4 options
/// per question.
pub const ASK_USER_MAX_OPTIONS: usize = 4;

/// The longest `header`, counted in characters, not bytes, so a header in any script gets the same
/// room.
///
/// PROVENANCE: claude-code's `AskUserQuestion` schema, as the T3a brief states it: a header of at
/// most 12 characters, which is what fits a chip in a client's question card.
pub const ASK_USER_MAX_HEADER_CHARS: usize = 12;

/// What `Declined` says to the model. Its second sentence is the point: a human who dismissed a
/// question did not forget to answer it.
///
/// PROVENANCE: the T3a brief's wording (coordinator, 2026-10-06), verbatim.
const DECLINED: &str = "The user dismissed the question without answering. Do not ask it \
                        again. Continue with your best judgement and say what you assumed, or \
                        stop and explain what you need.";

/// What `NobodyToAsk` says to the model.
///
/// PROVENANCE: the T3a brief's wording, verbatim.
const NOBODY_TO_ASK: &str = "Nobody is available to answer: no client is attached to this \
                             session. Continue with your best judgement and say what you assumed.";

/// What `TimedOut` says to the model.
///
/// PROVENANCE: the T3a brief's wording, verbatim.
const TIMED_OUT: &str =
    "No answer arrived in time. Continue with your best judgement and say what you assumed.";

/// What `Cancelled` says to the model.
///
/// PROVENANCE: the T3a brief's wording, verbatim.
const CANCELLED: &str = "The question was cancelled.";

/// What an answer line says for a question the seam returned no answer for. Unreachable through
/// `server` (it refuses an answer count that differs from the question count, and an answer with
/// neither a label nor text); it exists so the tool stays total over a `UserOperations` that
/// misbehaves, instead of printing a blank answer line or indexing out of bounds.
///
/// PROVENANCE: NONE, flagged as such. The brief fixes no wording for an answer line with nothing
/// in it, because `server` never lets one exist.
const NO_ANSWER: &str = "(no answer)";

/// How long `render_call` lets a question run before it cuts it, in characters.
///
/// PROVENANCE: NONE, flagged as such. A card line is one line; 80 is the width `webfetch`'s own
/// `render_call` keeps its URL under.
const CARD_QUESTION_CHARS: usize = 80;

/// The arguments: one list of questions, and nothing else. An unknown argument, at any level, is
/// `invalid_args`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    questions: Vec<QuestionArgs>,
}

/// One question as the model wrote it. `multiple` is `Option` so a `null` is read as "not set",
/// like `read`'s optional integers.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QuestionArgs {
    question: String,
    #[serde(default)]
    header: Option<String>,
    options: Vec<OptionArgs>,
    #[serde(default)]
    multiple: Option<bool>,
}

/// One option as the model wrote it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OptionArgs {
    label: String,
    #[serde(default)]
    description: Option<String>,
}

impl Tool for AskUser {
    fn name(&self) -> &'static str {
        ASK_USER_TOOL_NAME
    }

    fn description(&self) -> &'static str {
        "Ask the human 1 to 4 multiple-choice questions and wait for the answers, which come back \
         as this call's result. Use it only when you are blocked on a decision that is theirs to \
         make and that the request, the code or a sensible default cannot settle. Give 2 to 4 \
         concrete options per question and put the one you recommend first. The human can always \
         type their own answer instead of picking an option. Never use it to ask whether to \
         continue."
    }

    fn input_schema(&self) -> serde_json::Value {
        let option = schema::object(
            &[
                (
                    "label",
                    schema::string(
                        "What the choice is called, a few words. Not empty, and different from \
                         the other labels of the same question.",
                    ),
                ),
                (
                    "description",
                    schema::string(
                        "What picking this choice means or leads to. Defaults to no description.",
                    ),
                ),
            ],
            &["label"],
        );
        let options = bounded_array(
            schema::array(
                "The choices, 2 to 4. Put the one you recommend first.",
                option,
            ),
            ASK_USER_MIN_OPTIONS,
            ASK_USER_MAX_OPTIONS,
        );
        let question = schema::object(
            &[
                (
                    "question",
                    schema::string("The whole question, ending with a question mark. Not empty."),
                ),
                (
                    "header",
                    schema::string(
                        "A very short label for the question, at most 12 characters. Defaults \
                         to no label.",
                    ),
                ),
                ("options", options),
                (
                    "multiple",
                    schema::boolean(
                        "Whether the human may pick more than one option. Defaults to false.",
                    ),
                ),
            ],
            &["question", "options"],
        );
        let questions = bounded_array(
            schema::array("The questions to ask, 1 to 4.", question),
            1,
            ASK_USER_MAX_QUESTIONS,
        );
        schema::object(&[("questions", questions)], &["questions"])
    }

    fn prompt_snippet(&self) -> &'static str {
        "ask_user: Ask the human 1 to 4 multiple-choice questions mid-turn; their answers come \
         back as the result. Use it only when you are blocked on a decision that is theirs to \
         make and that the request, the code or a sensible default cannot settle. Give 2 to 4 \
         concrete options per question and put the one you recommend first. The human may type \
         their own answer instead of picking one. Never use it to ask \"should I continue?\"."
    }

    fn execute(
        &self,
        ctx: &ToolContext<'_>,
        args: serde_json::Value,
    ) -> Result<ToolOutput, ToolFailure> {
        let questions = parse_questions(args)?;
        let body = match ctx.user.ask(&questions) {
            AskOutcome::Answered(answers) => answered_body(&questions, &answers),
            AskOutcome::Declined => DECLINED.to_string(),
            AskOutcome::NobodyToAsk => NOBODY_TO_ASK.to_string(),
            AskOutcome::TimedOut => TIMED_OUT.to_string(),
            AskOutcome::Cancelled => CANCELLED.to_string(),
        };
        Ok(ToolOutput::plain(body))
    }

    fn render_call(&self, args: &serde_json::Value) -> String {
        match args
            .get("questions")
            .and_then(serde_json::Value::as_array)
            .map(Vec::as_slice)
        {
            Some([only]) => match only.get("question").and_then(serde_json::Value::as_str) {
                Some(question) => format!("ask_user: {}", clip(question)),
                None => "ask_user: 1 question".to_string(),
            },
            Some(many) => format!("ask_user: {} questions", many.len()),
            None => "ask_user: <invalid args>".to_string(),
        }
    }

    fn render_result(&self, _args: &serde_json::Value, result: ResultView<'_>) -> String {
        match result {
            // An answered body is `Q1:` / `A1:` pairs: the card shows the answers, the part a
            // human reading the transcript wants. Every other body is one sentence, shown whole.
            ResultView::Ok { body } | ResultView::Evicted { body, .. } => summary_of(body),
            ResultView::Failed { message, .. } | ResultView::Synthetic { message, .. } => {
                message.to_string()
            }
        }
    }
}

/// `array` with `minItems`/`maxItems` added: `schema::array` has no bounds of its own, and the
/// limits are worth stating to the model in the shape it is validated in.
fn bounded_array(mut array: serde_json::Value, min: usize, max: usize) -> serde_json::Value {
    array["minItems"] = serde_json::json!(min);
    array["maxItems"] = serde_json::json!(max);
    array
}

/// Parses and validates the arguments into the seam's own types. Every refusal is `invalid_args`
/// and names the question (and option) by its 1-based position; nothing here panics.
fn parse_questions(args: serde_json::Value) -> Result<Vec<Question>, ToolFailure> {
    let args: Args = serde_json::from_value(args)
        .map_err(|e| ToolFailure::invalid_args(format!("ask_user: {e}")))?;

    if args.questions.is_empty() || args.questions.len() > ASK_USER_MAX_QUESTIONS {
        return Err(ToolFailure::invalid_args(format!(
            "ask_user: questions must hold 1 to {ASK_USER_MAX_QUESTIONS} entries, got {}",
            args.questions.len()
        )));
    }

    let mut parsed = Vec::with_capacity(args.questions.len());
    for (index, question) in args.questions.into_iter().enumerate() {
        let number = index + 1;
        if question.question.trim().is_empty() {
            return Err(ToolFailure::invalid_args(format!(
                "ask_user: question {number} is empty"
            )));
        }
        if let Some(header) = &question.header {
            let chars = header.chars().count();
            if chars > ASK_USER_MAX_HEADER_CHARS {
                return Err(ToolFailure::invalid_args(format!(
                    "ask_user: question {number}'s header is {chars} characters; the limit is \
                     {ASK_USER_MAX_HEADER_CHARS}"
                )));
            }
        }
        let count = question.options.len();
        if !(ASK_USER_MIN_OPTIONS..=ASK_USER_MAX_OPTIONS).contains(&count) {
            return Err(ToolFailure::invalid_args(format!(
                "ask_user: question {number} must have {ASK_USER_MIN_OPTIONS} to \
                 {ASK_USER_MAX_OPTIONS} options, got {count}"
            )));
        }
        let mut options: Vec<QuestionOption> = Vec::with_capacity(count);
        for (position, option) in question.options.into_iter().enumerate() {
            if option.label.trim().is_empty() {
                return Err(ToolFailure::invalid_args(format!(
                    "ask_user: question {number}, option {} has an empty label",
                    position + 1
                )));
            }
            if options.iter().any(|seen| seen.label == option.label) {
                return Err(ToolFailure::invalid_args(format!(
                    "ask_user: question {number} repeats the option label {:?}",
                    option.label
                )));
            }
            options.push(QuestionOption {
                label: option.label,
                description: option.description,
            });
        }
        parsed.push(Question {
            question: question.question,
            header: question.header,
            options,
            multiple: question.multiple.unwrap_or(false),
        });
    }
    Ok(parsed)
}

/// The body of an answered call: one pair of lines per question, `Q1: <question>` then
/// `A1: <answer>`, a blank line between pairs. A question the seam returned no answer for reads
/// [`NO_ANSWER`] (see its doc).
fn answered_body(questions: &[Question], answers: &[Answer]) -> String {
    questions
        .iter()
        .enumerate()
        .map(|(index, question)| {
            let number = index + 1;
            format!(
                "Q{number}: {}\nA{number}: {}",
                question.question,
                answer_text(answers.get(index))
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// One answer as a line of text: the picked labels joined by `, `, or the typed text, or
/// `<labels> — <text>` when both are present. The text is trimmed at its edges, so a trailing
/// newline cannot break the pair structure of the body.
fn answer_text(answer: Option<&Answer>) -> String {
    let Some(answer) = answer else {
        return NO_ANSWER.to_string();
    };
    let labels = answer.selected.join(", ");
    let text = answer
        .text
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty());
    match (labels.is_empty(), text) {
        (false, Some(text)) => format!("{labels} \u{2014} {text}"),
        (false, None) => labels,
        (true, Some(text)) => text.to_string(),
        (true, None) => NO_ANSWER.to_string(),
    }
}

/// What a result card shows: the answer lines (at most three) of an answered body, else the
/// body's first line.
fn summary_of(body: &str) -> String {
    let answers: Vec<&str> = body
        .lines()
        .filter(|line| is_answer_line(line))
        .take(3)
        .collect();
    if answers.is_empty() {
        body.lines().next().unwrap_or_default().to_string()
    } else {
        answers.join("\n")
    }
}

/// Whether `line` is an `A<number>: ` line of an answered body.
fn is_answer_line(line: &str) -> bool {
    line.strip_prefix('A').is_some_and(|rest| {
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        digits > 0 && rest[digits..].starts_with(": ")
    })
}

/// A question as one card line: whitespace collapsed to single spaces, and cut at
/// [`CARD_QUESTION_CHARS`] characters with three dots (ASCII, like the rest of the tool's own
/// words).
fn clip(question: &str) -> String {
    let flat = question.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= CARD_QUESTION_CHARS {
        return flat;
    }
    let cut: String = flat.chars().take(CARD_QUESTION_CHARS).collect();
    format!("{cut}...")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::local::LocalFsOperations;
    use crate::testutil::{RecordingUser, ctx_with_user};
    use hephaestus_events::ErrorClass;

    fn pick(labels: &[&str]) -> Answer {
        Answer {
            selected: labels.iter().map(|label| label.to_string()).collect(),
            text: None,
        }
    }

    fn typed(text: &str) -> Answer {
        Answer {
            selected: Vec::new(),
            text: Some(text.to_string()),
        }
    }

    /// Runs the tool against a seam that answers `outcome`, returning the result and what the
    /// seam was asked.
    fn run(
        args: serde_json::Value,
        outcome: AskOutcome,
    ) -> (Result<ToolOutput, ToolFailure>, Vec<Vec<Question>>) {
        let user = RecordingUser::new(outcome);
        let fs = LocalFsOperations;
        let context = ctx_with_user(&fs, &user);
        let result = AskUser.execute(&context, args);
        (result, user.calls())
    }

    fn one_question() -> serde_json::Value {
        serde_json::json!({
            "questions": [{
                "question": "Which database?",
                "header": "Database",
                "options": [
                    { "label": "SQLite", "description": "one file" },
                    { "label": "Postgres" }
                ]
            }]
        })
    }

    fn refusal(args: serde_json::Value) -> ToolFailure {
        let (result, calls) = run(args, AskOutcome::Declined);
        assert!(
            calls.is_empty(),
            "an invalid call must never reach the human: {calls:?}"
        );
        let failure = result.expect_err("these arguments must be refused");
        assert_eq!(failure.class(), ErrorClass::InvalidRequest);
        failure
    }

    fn options(n: usize) -> serde_json::Value {
        let list: Vec<serde_json::Value> = (0..n)
            .map(|i| serde_json::json!({ "label": format!("option {i}") }))
            .collect();
        serde_json::Value::Array(list)
    }

    // ---- arguments reach the seam as the model wrote them ----

    #[test]
    fn a_valid_call_hands_the_seam_exactly_the_questions_the_model_wrote() {
        let args = serde_json::json!({
            "questions": [
                {
                    "question": "Which database?",
                    "header": "Database",
                    "options": [
                        { "label": "SQLite", "description": "one file" },
                        { "label": "Postgres" }
                    ],
                    "multiple": true
                },
                {
                    "question": "Keep the old table?",
                    "options": [{ "label": "Yes" }, { "label": "No" }]
                }
            ]
        });
        let (result, calls) = run(args, AskOutcome::Cancelled);
        result.expect("a valid call succeeds");
        assert_eq!(
            calls,
            vec![vec![
                Question {
                    question: "Which database?".to_string(),
                    header: Some("Database".to_string()),
                    options: vec![
                        QuestionOption {
                            label: "SQLite".to_string(),
                            description: Some("one file".to_string()),
                        },
                        QuestionOption {
                            label: "Postgres".to_string(),
                            description: None,
                        },
                    ],
                    multiple: true,
                },
                Question {
                    question: "Keep the old table?".to_string(),
                    header: None,
                    options: vec![
                        QuestionOption {
                            label: "Yes".to_string(),
                            description: None,
                        },
                        QuestionOption {
                            label: "No".to_string(),
                            description: None,
                        },
                    ],
                    multiple: false,
                },
            ]],
            "one call to the seam, carrying both questions in order; `multiple` defaults to false"
        );
    }

    #[test]
    fn null_header_description_and_multiple_read_as_not_set() {
        let args = serde_json::json!({
            "questions": [{
                "question": "Which?",
                "header": null,
                "multiple": null,
                "options": [
                    { "label": "A", "description": null },
                    { "label": "B" }
                ]
            }]
        });
        let (result, calls) = run(args, AskOutcome::Cancelled);
        result.expect("nulls for optional fields are accepted");
        let question = &calls[0][0];
        assert_eq!(question.header, None);
        assert!(!question.multiple);
        assert_eq!(question.options[0].description, None);
    }

    // ---- every limit, at the edge and one over ----

    #[test]
    fn one_to_four_questions_are_accepted_and_none_or_five_are_not() {
        for n in 1..=ASK_USER_MAX_QUESTIONS {
            let questions: Vec<serde_json::Value> = (0..n)
                .map(|i| serde_json::json!({ "question": format!("q{i}?"), "options": options(2) }))
                .collect();
            let (result, calls) = run(
                serde_json::json!({ "questions": questions }),
                AskOutcome::Cancelled,
            );
            result.unwrap_or_else(|f| panic!("{n} questions must be accepted: {f:?}"));
            assert_eq!(calls[0].len(), n);
        }
        for n in [0, ASK_USER_MAX_QUESTIONS + 1] {
            let questions: Vec<serde_json::Value> = (0..n)
                .map(|i| serde_json::json!({ "question": format!("q{i}?"), "options": options(2) }))
                .collect();
            let failure = refusal(serde_json::json!({ "questions": questions }));
            assert!(
                failure.message().contains("1 to 4") && failure.message().contains(&n.to_string()),
                "{}",
                failure.message()
            );
        }
    }

    #[test]
    fn two_to_four_options_are_accepted_and_one_or_five_are_not() {
        for n in ASK_USER_MIN_OPTIONS..=ASK_USER_MAX_OPTIONS {
            let args =
                serde_json::json!({ "questions": [{ "question": "q?", "options": options(n) }] });
            let (result, calls) = run(args, AskOutcome::Cancelled);
            result.unwrap_or_else(|f| panic!("{n} options must be accepted: {f:?}"));
            assert_eq!(calls[0][0].options.len(), n);
        }
        for n in [0, 1, ASK_USER_MAX_OPTIONS + 1] {
            let failure = refusal(
                serde_json::json!({ "questions": [{ "question": "q?", "options": options(n) }] }),
            );
            assert!(
                failure.message().contains("question 1")
                    && failure.message().contains("2 to 4")
                    && failure.message().contains(&format!("got {n}")),
                "{}",
                failure.message()
            );
        }
    }

    #[test]
    fn a_header_of_twelve_characters_is_accepted_and_thirteen_is_not() {
        let with_header = |header: &str| {
            serde_json::json!({ "questions": [{
                "question": "q?", "header": header, "options": options(2)
            }] })
        };
        let (result, _) = run(with_header("123456789012"), AskOutcome::Cancelled);
        result.expect("12 characters is the limit, inclusive");
        // Characters, not bytes: twelve 3-byte characters are 36 bytes and are still accepted.
        let (result, _) = run(with_header(&"\u{65e5}".repeat(12)), AskOutcome::Cancelled);
        result.expect("the limit counts characters, not bytes");

        let failure = refusal(with_header("1234567890123"));
        assert!(
            failure.message().contains("question 1")
                && failure.message().contains("header")
                && failure.message().contains("13")
                && failure.message().contains("12"),
            "{}",
            failure.message()
        );
    }

    #[test]
    fn an_empty_question_is_refused_naming_its_position() {
        for text in ["", "   \n\t "] {
            let failure = refusal(serde_json::json!({ "questions": [
                { "question": "fine?", "options": options(2) },
                { "question": text, "options": options(2) }
            ] }));
            assert!(
                failure.message().contains("question 2") && failure.message().contains("empty"),
                "{}",
                failure.message()
            );
        }
    }

    #[test]
    fn an_empty_label_is_refused_naming_its_position() {
        for label in ["", "  "] {
            let failure = refusal(serde_json::json!({ "questions": [{
                "question": "q?",
                "options": [{ "label": "fine" }, { "label": label }]
            }] }));
            assert!(
                failure.message().contains("question 1")
                    && failure.message().contains("option 2")
                    && failure.message().contains("empty label"),
                "{}",
                failure.message()
            );
        }
    }

    #[test]
    fn a_repeated_label_within_one_question_is_refused_but_across_questions_is_not() {
        let failure = refusal(serde_json::json!({ "questions": [{
            "question": "q?",
            "options": [{ "label": "Yes" }, { "label": "No" }, { "label": "Yes" }]
        }] }));
        assert!(
            failure.message().contains("question 1") && failure.message().contains("\"Yes\""),
            "{}",
            failure.message()
        );

        let (result, _) = run(
            serde_json::json!({ "questions": [
                { "question": "a?", "options": [{ "label": "Yes" }, { "label": "No" }] },
                { "question": "b?", "options": [{ "label": "Yes" }, { "label": "No" }] }
            ] }),
            AskOutcome::Cancelled,
        );
        result.expect("labels need only be unique within their own question");
    }

    // ---- unknown and malformed arguments are the crate's ordinary invalid-args failure ----

    #[test]
    fn an_unknown_field_is_refused_at_every_level() {
        let cases = [
            serde_json::json!({ "questions": [{ "question": "q?", "options": options(2) }], "extra": 1 }),
            serde_json::json!({ "questions": [{ "question": "q?", "options": options(2), "extra": 1 }] }),
            serde_json::json!({ "questions": [{ "question": "q?", "options": [
                { "label": "a", "extra": 1 }, { "label": "b" }
            ] }] }),
        ];
        for args in cases {
            let failure = refusal(args);
            assert!(
                failure.message().starts_with("ask_user: ")
                    && failure.message().contains("unknown field `extra`"),
                "{}",
                failure.message()
            );
        }
    }

    #[test]
    fn missing_and_mistyped_fields_are_refused() {
        let cases = [
            serde_json::Value::Null,
            serde_json::json!([]),
            serde_json::json!({}),
            serde_json::json!({ "questions": "no" }),
            serde_json::json!({ "questions": [7] }),
            serde_json::json!({ "questions": [{ "options": options(2) }] }),
            serde_json::json!({ "questions": [{ "question": "q?" }] }),
            serde_json::json!({ "questions": [{ "question": 3, "options": options(2) }] }),
            serde_json::json!({ "questions": [{ "question": "q?", "options": [{ "description": "x" }, { "label": "b" }] }] }),
            serde_json::json!({ "questions": [{ "question": "q?", "options": options(2), "multiple": "yes" }] }),
            serde_json::json!({ "questions": [{ "question": "q?", "options": options(2), "header": 5 }] }),
        ];
        for args in cases {
            let failure = refusal(args.clone());
            assert!(
                failure.message().starts_with("ask_user: "),
                "{args:?}: {}",
                failure.message()
            );
        }
    }

    // ---- every outcome is Ok, and its body is exactly the brief's ----

    #[test]
    fn declined_nobody_timed_out_and_cancelled_are_ok_with_their_exact_bodies() {
        let cases = [
            (
                AskOutcome::Declined,
                "The user dismissed the question without answering. Do not ask it again. Continue \
                 with your best judgement and say what you assumed, or stop and explain what you \
                 need.",
            ),
            (
                AskOutcome::NobodyToAsk,
                "Nobody is available to answer: no client is attached to this session. Continue \
                 with your best judgement and say what you assumed.",
            ),
            (
                AskOutcome::TimedOut,
                "No answer arrived in time. Continue with your best judgement and say what you \
                 assumed.",
            ),
            (AskOutcome::Cancelled, "The question was cancelled."),
        ];
        for (outcome, body) in cases {
            let (result, calls) = run(one_question(), outcome.clone());
            let output = result.unwrap_or_else(|f| panic!("{outcome:?} must be Ok, got {f:?}"));
            assert_eq!(output.body, body, "{outcome:?}");
            assert!(output.eviction_hint.is_none());
            assert_eq!(calls.len(), 1, "one ask per call ({outcome:?})");
        }
    }

    #[test]
    fn nobody_to_ask_is_what_the_shipped_default_seam_produces() {
        let fs = LocalFsOperations;
        let cwd = std::env::temp_dir();
        let context = crate::testutil::ctx(&cwd, &fs);
        let output = AskUser
            .execute(&context, one_question())
            .expect("NoUser's answer is Ok");
        assert!(output.body.starts_with("Nobody is available to answer"));
    }

    #[test]
    fn an_answer_names_the_picked_labels_joined_by_comma_space() {
        let args = serde_json::json!({ "questions": [{
            "question": "Which databases?",
            "multiple": true,
            "options": [{ "label": "SQLite" }, { "label": "Postgres" }, { "label": "MySQL" }]
        }] });
        let (result, _) = run(args, AskOutcome::Answered(vec![pick(&["SQLite", "MySQL"])]));
        assert_eq!(
            result.unwrap().body,
            "Q1: Which databases?\nA1: SQLite, MySQL"
        );
    }

    #[test]
    fn an_answer_that_is_only_text_is_the_text() {
        let (result, _) = run(
            one_question(),
            AskOutcome::Answered(vec![typed("whatever is already installed")]),
        );
        assert_eq!(
            result.unwrap().body,
            "Q1: Which database?\nA1: whatever is already installed"
        );
    }

    #[test]
    fn an_answer_with_both_is_labels_then_an_em_dash_then_the_text() {
        let (result, _) = run(
            one_question(),
            AskOutcome::Answered(vec![Answer {
                selected: vec!["SQLite".to_string()],
                text: Some("but keep it out of the repo".to_string()),
            }]),
        );
        assert_eq!(
            result.unwrap().body,
            "Q1: Which database?\nA1: SQLite \u{2014} but keep it out of the repo"
        );
    }

    #[test]
    fn several_pairs_are_separated_by_exactly_one_blank_line_and_nothing_trails() {
        let args = serde_json::json!({ "questions": [
            { "question": "First?", "options": options(2) },
            { "question": "Second?", "options": options(2) },
            { "question": "Third?", "options": options(2) }
        ] });
        let (result, _) = run(
            args,
            AskOutcome::Answered(vec![
                pick(&["option 0"]),
                typed("neither"),
                pick(&["option 1"]),
            ]),
        );
        assert_eq!(
            result.unwrap().body,
            "Q1: First?\nA1: option 0\n\nQ2: Second?\nA2: neither\n\nQ3: Third?\nA3: option 1"
        );
    }

    #[test]
    fn typed_text_is_trimmed_at_its_edges_so_it_cannot_break_the_pairs() {
        let (result, _) = run(
            one_question(),
            AskOutcome::Answered(vec![typed("  postgres, please\n\n")]),
        );
        assert_eq!(
            result.unwrap().body,
            "Q1: Which database?\nA1: postgres, please"
        );
    }

    /// The tool stays total over a `UserOperations` that returns the wrong number of answers, or
    /// an empty one: no panic, and no blank answer line.
    #[test]
    fn a_misbehaving_seam_gets_a_placeholder_instead_of_a_panic_or_a_blank_line() {
        let args = serde_json::json!({ "questions": [
            { "question": "First?", "options": options(2) },
            { "question": "Second?", "options": options(2) }
        ] });
        let (result, _) = run(
            args.clone(),
            AskOutcome::Answered(vec![Answer {
                selected: Vec::new(),
                text: Some("   ".to_string()),
            }]),
        );
        assert_eq!(
            result.unwrap().body,
            "Q1: First?\nA1: (no answer)\n\nQ2: Second?\nA2: (no answer)"
        );
        let (result, _) = run(args, AskOutcome::Answered(Vec::new()));
        assert_eq!(
            result.unwrap().body,
            "Q1: First?\nA1: (no answer)\n\nQ2: Second?\nA2: (no answer)"
        );
    }

    // ---- the advertised surface ----

    #[test]
    fn the_name_is_ask_user_and_the_constant_is_the_one_source_of_it() {
        assert_eq!(AskUser.name(), "ask_user");
        assert_eq!(AskUser.name(), ASK_USER_TOOL_NAME);
    }

    #[test]
    fn the_schema_is_closed_at_every_level_and_states_every_limit() {
        let schema = AskUser.input_schema();
        assert_eq!(schema["type"], serde_json::json!("object"));
        assert_eq!(schema["required"], serde_json::json!(["questions"]));
        assert_eq!(schema["additionalProperties"], serde_json::json!(false));

        let questions = &schema["properties"]["questions"];
        assert_eq!(questions["type"], serde_json::json!("array"));
        assert_eq!(questions["minItems"], serde_json::json!(1));
        assert_eq!(
            questions["maxItems"],
            serde_json::json!(ASK_USER_MAX_QUESTIONS)
        );

        let question = &questions["items"];
        assert_eq!(question["additionalProperties"], serde_json::json!(false));
        assert_eq!(
            question["required"],
            serde_json::json!(["question", "options"])
        );
        let options = &question["properties"]["options"];
        assert_eq!(options["minItems"], serde_json::json!(ASK_USER_MIN_OPTIONS));
        assert_eq!(options["maxItems"], serde_json::json!(ASK_USER_MAX_OPTIONS));
        assert_eq!(
            question["properties"]["multiple"]["type"],
            serde_json::json!("boolean")
        );
        assert_eq!(
            question["properties"]["header"]["type"],
            serde_json::json!("string")
        );

        let option = &options["items"];
        assert_eq!(option["additionalProperties"], serde_json::json!(false));
        assert_eq!(option["required"], serde_json::json!(["label"]));
    }

    /// Every optional property, at every level, says what it defaults to — the rule
    /// `catalog.rs`'s `descriptions_name_their_defaults` holds the top level to, applied below it.
    #[test]
    fn every_optional_nested_property_names_its_default() {
        let schema = AskUser.input_schema();
        let question = &schema["properties"]["questions"]["items"];
        let option = &question["properties"]["options"]["items"];
        for (object, optional) in [
            (question, ["header", "multiple"].as_slice()),
            (option, ["description"].as_slice()),
        ] {
            for name in optional {
                let description = object["properties"][name]["description"]
                    .as_str()
                    .unwrap_or_else(|| panic!("{name} has no description"));
                assert!(
                    description.to_ascii_lowercase().contains("default"),
                    "{name}: {description}"
                );
            }
        }
    }

    #[test]
    fn the_advertised_text_states_the_limits_and_the_rules_of_use() {
        for text in [AskUser.description(), AskUser.prompt_snippet()] {
            for needle in [
                "1 to 4",
                "2 to 4",
                "recommend",
                "first",
                "blocked",
                "decision",
                "theirs",
                "their own answer",
            ] {
                assert!(text.contains(needle), "{needle:?} missing from {text:?}");
            }
            assert!(
                text.contains("continue"),
                "the never-ask-whether-to-continue rule is missing from {text:?}"
            );
        }
        assert!(AskUser.prompt_snippet().starts_with("ask_user: "));
    }

    /// The harness's own words are plain ASCII (this module's doc): a non-ASCII character in a
    /// fixed string would raise the web client's tool-card warning on every call. The one fixed
    /// non-ASCII string, the em dash in a both-present answer, is built at runtime and is not in
    /// this list.
    #[test]
    fn every_fixed_string_but_the_answer_separator_is_plain_ascii() {
        fn collect(value: &serde_json::Value, out: &mut Vec<String>) {
            match value {
                serde_json::Value::String(text) => out.push(text.clone()),
                serde_json::Value::Array(items) => items.iter().for_each(|v| collect(v, out)),
                serde_json::Value::Object(map) => map.values().for_each(|v| collect(v, out)),
                _ => {}
            }
        }
        let mut strings = vec![
            AskUser.description().to_string(),
            AskUser.prompt_snippet().to_string(),
            DECLINED.to_string(),
            NOBODY_TO_ASK.to_string(),
            TIMED_OUT.to_string(),
            CANCELLED.to_string(),
            NO_ANSWER.to_string(),
        ];
        collect(&AskUser.input_schema(), &mut strings);
        for string in strings {
            assert!(string.is_ascii(), "not plain ASCII: {string:?}");
        }
        for args in [
            serde_json::json!({}),
            serde_json::json!({ "questions": [] }),
            serde_json::json!({ "questions": [{ "question": "q?", "options": options(1) }] }),
            serde_json::json!({ "questions": [{ "question": "q?", "options": options(9) }] }),
            serde_json::json!({ "questions": [{ "question": "q?", "header": "x".repeat(20), "options": options(2) }] }),
            serde_json::json!({ "questions": [{ "question": "", "options": options(2) }] }),
            serde_json::json!({ "questions": [{ "question": "q?", "options": [{ "label": "" }, { "label": "b" }] }] }),
        ] {
            let message = refusal(args).message().to_string();
            assert!(message.is_ascii(), "not plain ASCII: {message:?}");
        }
    }

    // ---- renderers ----

    #[test]
    fn render_call_names_the_question_or_the_count() {
        assert_eq!(
            AskUser.render_call(&one_question()),
            "ask_user: Which database?"
        );
        let two = serde_json::json!({ "questions": [{}, {}] });
        assert_eq!(AskUser.render_call(&two), "ask_user: 2 questions");
        let unnamed = serde_json::json!({ "questions": [{ "question": 4 }] });
        assert_eq!(AskUser.render_call(&unnamed), "ask_user: 1 question");
        assert_eq!(
            AskUser.render_call(&serde_json::Value::Null),
            "ask_user: <invalid args>"
        );
    }

    #[test]
    fn render_call_flattens_and_cuts_a_long_question_in_plain_ascii() {
        let long = format!("{}\n{}?", "word ".repeat(40), "tail");
        let args = serde_json::json!({ "questions": [{ "question": long }] });
        let line = AskUser.render_call(&args);
        assert!(!line.contains('\n'), "{line:?}");
        assert!(line.is_ascii(), "{line:?}");
        assert!(line.ends_with("..."), "{line:?}");
        assert!(
            line.chars().count() <= "ask_user: ".len() + CARD_QUESTION_CHARS + 3,
            "{line:?}"
        );
    }

    #[test]
    fn render_result_shows_the_answers_of_an_answered_body_and_the_sentence_otherwise() {
        let answered = "Q1: One?\nA1: a\n\nQ2: Two?\nA2: b \u{2014} c";
        assert_eq!(
            AskUser.render_result(&serde_json::Value::Null, ResultView::Ok { body: answered }),
            "A1: a\nA2: b \u{2014} c"
        );
        assert_eq!(
            AskUser.render_result(
                &serde_json::Value::Null,
                ResultView::Ok {
                    body: "The question was cancelled."
                }
            ),
            "The question was cancelled."
        );
        assert_eq!(
            AskUser.render_result(
                &serde_json::Value::Null,
                ResultView::Failed {
                    class: ErrorClass::InvalidRequest,
                    message: "ask_user: bad"
                }
            ),
            "ask_user: bad"
        );
    }

    // ---- the provenance mechanism, scoped to this module ----

    #[test]
    fn every_pub_const_has_a_provenance_comment() {
        let source = include_str!("ask_user.rs");
        let lines: Vec<&str> = source.lines().collect();

        let mut checked = 0;
        for (index, line) in lines.iter().enumerate() {
            if !line.trim_start().starts_with("pub const") {
                continue;
            }
            checked += 1;
            let mut doc = Vec::new();
            let mut cursor = index;
            while cursor > 0 && lines[cursor - 1].trim_start().starts_with("///") {
                doc.push(lines[cursor - 1]);
                cursor -= 1;
            }
            assert!(
                doc.iter().any(|d| d.contains("PROVENANCE:")),
                "`{}` (line {}) has no PROVENANCE: comment",
                line.trim(),
                index + 1
            );
        }
        assert_eq!(
            checked, 5,
            "expected the tool name and the four limits, found {checked} `pub const`s"
        );
    }
}
