//! Elicitation form mapping: which forms are supported and how custom answers attach.

use super::*;

#[test]
fn elicitation_single_select_is_supported_others_declined() {
    use serde_json::json;
    // string with oneOf (4-choice question) = supported. Labels/choices are reduced correctly.
    let schema: v1::ElicitationSchema = serde_json::from_value(json!({
        "type": "object",
        "properties": {
            "answer": {
                "type": "string",
                "title": "policy",
                "oneOf": [
                    {"const": "a", "title": "Plan A", "description": "Description A"},
                    {"const": "b", "title": "Plan B"}
                ]
            }
        }
    }))
    .expect("Can parse schema");
    let fields = simplify_elicitation_form(&schema).expect("Single selection form supported");
    assert_eq!(fields.len(), 1);
    assert_eq!(fields[0].name, "answer");
    assert_eq!(fields[0].label, "policy");
    assert_eq!(fields[0].options.len(), 2);
    assert_eq!(fields[0].options[0].value, "a");
    assert_eq!(fields[0].options[0].title, "Plan A");
    assert_eq!(
        fields[0].options[0].description.as_deref(),
        Some("Description A")
    );

    // Enum (single selection without title) is also supported = the value becomes the display name as is.
    let enum_schema: v1::ElicitationSchema = serde_json::from_value(json!({
        "type": "object",
        "properties": { "size": {"type": "string", "enum": ["S", "M", "L"]} }
    }))
    .expect("Can parse schema");
    let enum_fields = simplify_elicitation_form(&enum_schema).expect("Also supports enums");
    assert_eq!(enum_fields[0].options.len(), 3);
    assert_eq!(enum_fields[0].options[1].title, "M");

    // Contains boolean = Not supported because this UI cannot return it correctly (caller Decline).
    let bool_schema: v1::ElicitationSchema = serde_json::from_value(json!({
        "type": "object",
        "properties": { "ok": {"type": "boolean"} }
    }))
    .expect("Can parse schema");
    assert!(simplify_elicitation_form(&bool_schema).is_none());

    // Free input string without options is also not supported (because it is a text input).
    let text_schema: v1::ElicitationSchema = serde_json::from_value(json!({
        "type": "object",
        "properties": { "note": {"type": "string"} }
    }))
    .expect("Can parse schema");
    assert!(simplify_elicitation_form(&text_schema).is_none());
}

/// Claude Code's AskUserQuestion is delivered as is. For each question, select "Selection field/Optional Other field".
/// 2 properties come, so if you make it unsupported in the Other column, the question will not appear on the UI (actually it did not).
#[test]
fn ask_user_question_custom_answer_field_is_skipped_not_rejected() {
    use serde_json::json;
    let schema: v1::ElicitationSchema = serde_json::from_value(json!({
            "type": "object",
            "properties": {
                "question_0": {
                    "type": "string",
                    "title": "How to show PDF",
                    "oneOf": [
                        {"const": "A: In-app tabs", "title": "A: In-app tabs", "description": "Put it on the OS's WebView"},
                        {"const": "B: External app", "title": "B: External app"}
                    ]
                },
                "question_0_custom": {
                    "type": "string",
                    "title": "Other",
                    "description": "Type your own answer instead of choosing an option above (optional).",
                    "_meta": {
                        "_askUserQuestionCustomAnswer": {
                            "questionId": "question_0",
                            "isCustomAnswer": true
                        }
                    }
                }
            }
        }))
        .expect("Can parse schema");
    let fields = simplify_elicitation_form(&schema)
        .expect("You can also ask questions with the Other column.");
    assert_eq!(
        fields.len(),
        1,
        "The Other field does not count as a selection field."
    );
    assert_eq!(fields[0].name, "question_0");
    assert_eq!(fields[0].label, "How to show PDF");
    assert_eq!(fields[0].options.len(), 2);
    assert_eq!(
        fields[0].custom_answer.as_deref(),
        Some("question_0_custom"),
        "The Other column connects to the attached question (O17/opens a free input field)"
    );

    // If it is just free input without a mark, it is not supported as before (do not arbitrarily crush input that cannot be returned).
    let unmarked: v1::ElicitationSchema = serde_json::from_value(json!({
        "type": "object",
        "properties": {
            "question_0": {"type": "string", "enum": ["a", "b"]},
            "free": {"type": "string", "title": "Free description"}
        }
    }))
    .expect("Can parse schema");
    assert!(simplify_elicitation_form(&unmarked).is_none());

    // Also supports multiSelect questions (`type: array` `items.anyOf`).
    // While I was playing here, the ``please select multiple'' type of questions did not appear on the UI at all.
    let multi: v1::ElicitationSchema = serde_json::from_value(json!({
        "type": "object",
        "properties": {
            "question_0": {
                "type": "array",
                "title": "Function to insert",
                "items": {"anyOf": [
                    {"const": "search", "title": "search", "description": "Full text search"},
                    {"const": "Git", "title": "Git"}
                ]}
            },
            "question_0_custom": {
                "type": "string",
                "_meta": {"_askUserQuestionCustomAnswer": {"isCustomAnswer": true}}
            }
        }
    }))
    .expect("Can parse schema");
    let multi_fields =
        simplify_elicitation_form(&multi).expect("Multiple selection also supported");
    assert_eq!(multi_fields.len(), 1);
    assert!(multi_fields[0].multi, "Mark as multiple selection");
    assert_eq!(
        multi_fields[0].custom_answer.as_deref(),
        Some("question_0_custom"),
        "If there is no questionId, use the <question>_custom form of the name."
    );
    assert_eq!(multi_fields[0].label, "Function to insert");
    assert_eq!(multi_fields[0].options.len(), 2);
    assert_eq!(
        multi_fields[0].options[0].description.as_deref(),
        Some("Full text search")
    );

    // Even for multiple selections without a title (items.enum), the value becomes the display name as is.
    let plain_multi: v1::ElicitationSchema = serde_json::from_value(json!({
        "type": "object",
        "properties": {
            "tags": {"type": "array", "items": {"type": "string", "enum": ["a", "b", "c"]}}
        }
    }))
    .expect("Can parse schema");
    let plain = simplify_elicitation_form(&plain_multi).expect("items.enum is also supported");
    assert!(plain[0].multi);
    assert_eq!(plain[0].options[2].title, "c");
    assert!(
        plain[0].custom_answer.is_none(),
        "No input field is displayed for questions without Other field."
    );

    // There is only the Other column = there is nothing to choose from, so it is not supported.
    let only_custom: v1::ElicitationSchema = serde_json::from_value(json!({
        "type": "object",
        "properties": {
            "question_0_custom": {
                "type": "string",
                "_meta": {"_askUserQuestionCustomAnswer": {"isCustomAnswer": true}}
            }
        }
    }))
    .expect("Can parse schema");
    assert!(simplify_elicitation_form(&only_custom).is_none());
}

/// Other field's connection destination (O17): Prioritizes `questionId` over the name and connects it even if it comes before the selection field in the name order.
/// Discard the Other field that has no destination (as it is an optional entry, you can create an answer even if you skip it).
#[test]
fn custom_answer_fields_attach_to_their_question() {
    use serde_json::json;
    let schema: v1::ElicitationSchema = serde_json::from_value(json!({
        "type": "object",
        "properties": {
            "a_note": {
                "type": "string",
                "_meta": {"_askUserQuestionCustomAnswer": {"questionId": "z_pick"}}
            },
            "z_pick": {"type": "string", "enum": ["x", "y"]},
            "other_custom": {
                "type": "string",
                "_meta": {"_askUserQuestionCustomAnswer": {"isCustomAnswer": true}}
            }
        }
    }))
    .expect("Can parse schema");
    let fields = simplify_elicitation_form(&schema).expect("There is one selection field");
    assert_eq!(fields.len(), 1);
    assert_eq!(fields[0].name, "z_pick");
    assert_eq!(fields[0].custom_answer.as_deref(), Some("a_note"));
}

/// Current claude-agent-acp (≥ 0.84) attaches the Other column mark **only for AIR clients**, so a non-AIR
/// client (mycoder) receives `question_<n>_custom` as a plain free input with no `_meta`. Treat it as the
/// Other column via the stable name convention; treating it as unsupported would Decline every question
/// before the card is shown (the agent then reports "The user dismissed this question" without the user
/// ever seeing the choices).
#[test]
fn unmarked_custom_answer_field_is_attached_by_name() {
    use serde_json::json;
    // The exact shape adapter 0.116.0 sends to non-AIR clients: select field + unmarked Other column.
    let schema: v1::ElicitationSchema = serde_json::from_value(json!({
            "type": "object",
            "properties": {
                "question_0": {
                    "type": "string",
                    "title": "How to show PDF",
                    "oneOf": [
                        {"const": "A: In-app tabs", "title": "A: In-app tabs", "description": "Put it on the OS's WebView"},
                        {"const": "B: External app", "title": "B: External app"}
                    ]
                },
                "question_0_custom": {
                    "type": "string",
                    "title": "Other",
                    "description": "Type your own answer, or add a note to the option you chose above (optional)."
                }
            }
        }))
        .expect("Can parse schema");
    let fields = simplify_elicitation_form(&schema)
        .expect("The unmarked Other column must not reject the whole question");
    assert_eq!(fields.len(), 1);
    assert_eq!(fields[0].name, "question_0");
    assert_eq!(fields[0].options.len(), 2);
    assert_eq!(
        fields[0].custom_answer.as_deref(),
        Some("question_0_custom"),
        "The Other column attaches to the selection field by the name convention"
    );

    // Two questions (single selection + multiple selection), each with its unmarked Other column
    // (AskUserQuestion can ask several questions at once; the adapter keys them `question_<n>`).
    let multi: v1::ElicitationSchema = serde_json::from_value(json!({
        "type": "object",
        "properties": {
            "question_0": {
                "type": "string",
                "title": "Approach",
                "oneOf": [{"const": "a", "title": "Plan A"}, {"const": "b", "title": "Plan B"}]
            },
            "question_0_custom": {"type": "string", "title": "Other"},
            "question_1": {
                "type": "array",
                "title": "Features",
                "items": {"anyOf": [
                    {"const": "search", "title": "search"},
                    {"const": "git", "title": "Git"}
                ]}
            },
            "question_1_custom": {"type": "string", "title": "Other"}
        }
    }))
    .expect("Can parse schema");
    let fields =
        simplify_elicitation_form(&multi).expect("Both questions survive their Other columns");
    assert_eq!(fields.len(), 2, "The Other columns do not count as fields");
    assert_eq!(fields[0].name, "question_0");
    assert_eq!(
        fields[0].custom_answer.as_deref(),
        Some("question_0_custom")
    );
    assert_eq!(fields[1].name, "question_1");
    assert!(fields[1].multi, "Multiple selection is marked as such");
    assert_eq!(
        fields[1].custom_answer.as_deref(),
        Some("question_1_custom")
    );

    // A free input that pairs with nothing stays unsupported: do not answer what the UI cannot return.
    let orphan: v1::ElicitationSchema = serde_json::from_value(json!({
        "type": "object",
        "properties": {
            "question_0": {"type": "string", "enum": ["a", "b"]},
            "question_9_custom": {"type": "string", "title": "Other"}
        }
    }))
    .expect("Can parse schema");
    assert!(simplify_elicitation_form(&orphan).is_none());
}
