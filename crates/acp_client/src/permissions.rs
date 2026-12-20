//! Permission and elicitation requests: mapping to UI events and responses.

use super::*;

/// Collect all possible locations touched by permission requests (no duplication, in the order they appeared).
///
/// `locations` is correct, but depending on the adapter, it will be empty at the time of authorization request (search system is
/// Only write the location to `path` of rawInput). If you miss something, you'll just skip it because you don't know where it is.
/// So, look at the differential path and common keys for rawInput.
pub(crate) fn permission_paths(
    fields: &v1::ToolCallUpdateFields,
    diffs: &[PermissionDiff],
) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    let mut push = |path: String| {
        if !path.is_empty() && !paths.contains(&path) {
            paths.push(path);
        }
    };
    for location in fields.locations.iter().flatten() {
        push(location.path.display().to_string());
    }
    for diff in diffs {
        push(diff.path.clone());
    }
    if let Some(serde_json::Value::Object(input)) = &fields.raw_input {
        for key in ["file_path", "path", "notebook_path"] {
            if let Some(serde_json::Value::String(path)) = input.get(key) {
                push(path.clone());
            }
        }
    }
    paths
}

/// Request permission to call MCP's tool? ACP doesn't have a column for the source of the tool, so you can tell by the markings on the adapter:
/// codex-acp is the entire request's `_meta.is_mcp_tool_approval` (without title, connected to previous `tool_call` by id)
/// `_meta.is_mcp_tool_call` on the caller, `server` `tool` on the rawInput (in the form of a codex-acp MCP call).
/// Claude Code asks about MCP's tools with the title of `mcp__<server>__<tool>`, so the title is sufficient here.
pub fn is_mcp_tool_request(request: &v1::RequestPermissionRequest) -> bool {
    let flag = |meta: Option<&v1::Meta>, key: &str| {
        meta.and_then(|meta| meta.get(key))
            .and_then(serde_json::Value::as_bool)
            == Some(true)
    };
    flag(request.meta.as_ref(), "is_mcp_tool_approval")
        || flag(request.tool_call.meta.as_ref(), "is_mcp_tool_call")
        || request
            .tool_call
            .fields
            .raw_input
            .as_ref()
            .is_some_and(|raw| raw.get("server").is_some() && raw.get("tool").is_some())
}

pub(crate) async fn handle_permission_request(
    request: v1::RequestPermissionRequest,
    responder: acp::Responder<v1::RequestPermissionResponse>,
    event_tx: &mpsc::UnboundedSender<AgentEvent>,
) -> Result<(), acp::Error> {
    let title = request
        .tool_call
        .fields
        .title
        .clone()
        .unwrap_or_else(|| "Permission to execute tools".to_string());
    // If it is an editing tool, the difference will be displayed (for diff review).
    let diffs: Vec<PermissionDiff> = request
        .tool_call
        .fields
        .content
        .iter()
        .flatten()
        .filter_map(|content| match content {
            v1::ToolCallContent::Diff(diff) => Some(PermissionDiff {
                path: diff.path.display().to_string(),
                old_text: diff.old_text.clone(),
                new_text: diff.new_text.clone(),
            }),
            _ => None,
        })
        .collect();
    let kind = request.tool_call.fields.kind.map(map_tool_kind);
    let paths = permission_paths(&request.tool_call.fields, &diffs);
    let tool_call_id = request.tool_call.tool_call_id.0.to_string();
    let mcp_tool = is_mcp_tool_request(&request);
    // Make sure to show the actual arguments of tools without Diff (Bash/Fetch/MCP) before approval (ACP
    // Editing system (with Diff) is omitted to avoid redundancy since the content can be seen by showing the difference.
    let raw_input = if diffs.is_empty() {
        request
            .tool_call
            .fields
            .raw_input
            .as_ref()
            .and_then(|value| serde_json::to_string_pretty(value).ok())
    } else {
        None
    };
    let options: Vec<PermissionChoice> = request
        .options
        .iter()
        .map(|option| PermissionChoice {
            label: option.name.clone(),
            kind: match option.kind {
                v1::PermissionOptionKind::AllowOnce => PermissionKind::Allow,
                v1::PermissionOptionKind::AllowAlways => PermissionKind::AllowAlways,
                v1::PermissionOptionKind::RejectOnce => PermissionKind::Reject,
                v1::PermissionOptionKind::RejectAlways => PermissionKind::RejectAlways,
                _ => PermissionKind::Other,
            },
        })
        .collect();

    let (respond_tx, mut respond_rx) = mpsc::unbounded::<usize>();
    event_tx
        .unbounded_send(AgentEvent::PermissionRequest {
            title,
            kind,
            paths,
            diffs,
            raw_input,
            options,
            tool_call_id,
            mcp_tool,
            respond: respond_tx,
        })
        .ok();

    // Wait for user's decision (choice index). If sender is dropped, None = cancel.
    let chosen = respond_rx.next().await;
    let outcome = match chosen.and_then(|index| request.options.get(index)) {
        Some(option) => v1::RequestPermissionOutcome::Selected(v1::SelectedPermissionOutcome::new(
            option.option_id.clone(),
        )),
        None => v1::RequestPermissionOutcome::Cancelled,
    };
    responder.respond(v1::RequestPermissionResponse::new(outcome))
}

/// The `_meta` mark that the AskUserQuestion bridge can put in the "Free input Other field". No vendor prefix:
/// bridges agreed on this shared signature. Since claude-agent-acp 0.84 the mark is attached **only for AIR
/// clients** (nested under `_meta.jetbrains.air`), so every other client receives the field unmarked and it is
/// recognized by the `<selection field>_custom` naming convention instead ([`simplify_elicitation_form`]).
/// A string with options is an accessory to the selection field even without the mark (a defense that does not
/// discard the mark alone works the other way around: the mark never turns an option string into free input).
pub(crate) const CUSTOM_ANSWER_META_KEY: &str = "_askUserQuestionCustomAnswer";

/// Reduce Elicitation form of ACP to UI independent [`ElicitationField`] group.
/// **All properties are selection formula (single selection = string with `enum` / `oneOf`, multiple selection = array with `anyOf` / `enum`
/// Returns `Some` only when items). Forms containing text, numbers, and true/false information cannot be entered correctly using this UI.
/// Since it cannot be returned, make `None`=unsupported (caller Decline). By focusing on “letting them choose”,
/// If you press it, only the cards that will give you the answer will come out.
///
/// The exception is the Other column (free input) attached to each selection field. Claude Code's AskUserQuestion
/// sends 2 properties of "option Other field" per question, so treating the Other field as unsupported
/// **Declines the whole question before the card is shown** (= cannot answer the agent's question; the agent
/// reports "The user dismissed this question"). The Other field is recognized by the [`CUSTOM_ANSWER_META_KEY`]
/// mark or — what current adapters (claude-agent-acp ≥ 0.84) send to non-AIR clients — by the stable
/// `<selection field>_custom` naming convention. Do not make it an independent field; attach it to the selection
/// field it belongs to via [`ElicitationField::custom_answer`] (O17; the UI shows an input field below the choices).
/// A marked Other field whose target cannot be found is optional, so it is skipped. An **unmarked** free input is
/// accepted only through the naming convention — anything else stays unsupported (Decline) so that input this UI
/// cannot return is never silently dropped.
pub(crate) fn simplify_elicitation_form(
    schema: &v1::ElicitationSchema,
) -> Option<Vec<ElicitationField>> {
    if schema.properties.is_empty() {
        return None;
    }
    let mut fields = Vec::new();
    // Attachment question (name of selection field) → Name of Other field. Properties come in order of name, so from the selection column
    // Tie them together at the end so that you can tie them even if the Other column comes first.
    let mut custom_answers = std::collections::BTreeMap::new();
    // Free input without options: possibly an unmarked Other column (adapter ≥ 0.84 attaches the mark to AIR
    // clients only), so hold it here and pair it by name with a selection field afterwards.
    let mut unmarked_strings = Vec::new();
    for (name, property) in &schema.properties {
        let (options, multi, title) = match property {
            v1::ElicitationPropertySchema::String(string_schema) => {
                if is_custom_answer_field(string_schema) {
                    // Any Other field attached to the selection field — do not make it an independent field or make it unsupported
                    if let Some(question) = custom_answer_question(name, string_schema) {
                        custom_answers.insert(question, name.clone());
                    }
                    continue;
                }
                match single_select_options(string_schema) {
                    Some(options) => (options, false, string_schema.title.clone()),
                    None => {
                        unmarked_strings.push((name.clone(), string_schema));
                        continue;
                    }
                }
            }
            v1::ElicitationPropertySchema::Array(array_schema) => {
                let options = multi_select_options(&array_schema.items)?;
                (options, true, array_schema.title.clone())
            }
            _ => return None, // Not supported if there is even one number, true/false, or unknown type
        };
        if options.is_empty() {
            return None;
        }
        fields.push(ElicitationField {
            name: name.clone(),
            label: title.unwrap_or_else(|| name.clone()),
            options,
            multi,
            custom_answer: None,
        });
    }
    // An unmarked free input is an Other column only when its name points at a selection field of this form
    // (`question_<n>_custom` → `question_<n>`; the key shape is the bridge's documented stable contract).
    // Anything else — a text question proper, or an Other column whose selection field is missing — cannot be
    // returned correctly, so Decline as before instead of silently dropping the input.
    for (name, string_schema) in unmarked_strings {
        let question = custom_answer_question(&name, string_schema)
            .filter(|question| fields.iter().any(|field| &field.name == question))?;
        custom_answers.insert(question, name);
    }
    // Result of skipping only the Other column: 0 results = form with no selection. Decline as non-compliant.
    if fields.is_empty() {
        return None;
    }
    for field in &mut fields {
        field.custom_answer = custom_answers.remove(&field.name);
    }
    Some(fields)
}

/// Which question does the Other field belong to? `questionId` of the `_meta` mark is correct if present, otherwise
/// use the name derived from the `<question>_custom` name (AIR clients get the mark; adapters ≥ 0.84 send non-AIR
/// clients no mark at all, so the name convention is the remaining signal).
pub(crate) fn custom_answer_question(
    name: &str,
    schema: &v1::StringPropertySchema,
) -> Option<String> {
    let from_meta = schema
        .meta
        .as_ref()
        .and_then(|meta| meta.get(CUSTOM_ANSWER_META_KEY))
        .and_then(|marker| marker.get("questionId"))
        .and_then(|question| question.as_str());
    from_meta
        .or_else(|| name.strip_suffix("_custom"))
        .map(str::to_string)
}

/// Single selection string option (`oneOf` preferred, otherwise `enum`). Free input without either is `None` = not supported.
pub(crate) fn single_select_options(
    schema: &v1::StringPropertySchema,
) -> Option<Vec<ElicitationChoice>> {
    if let Some(one_of) = &schema.one_of {
        return Some(one_of.iter().map(enum_option_choice).collect());
    }
    let enum_values = schema.enum_values.as_ref()?;
    Some(
        enum_values
            .iter()
            .map(|value| ElicitationChoice {
                value: value.clone(),
                title: value.clone(),
                description: None,
            })
            .collect(),
    )
}

/// Multiple selection array choices (`items.anyOf` = with title / `items.enum` = value only).
/// Unknown items form is `None` = not supported (unreadable options are not played with blank cards).
pub(crate) fn multi_select_options(items: &v1::MultiSelectItems) -> Option<Vec<ElicitationChoice>> {
    match items {
        v1::MultiSelectItems::Titled(titled) => {
            Some(titled.options.iter().map(enum_option_choice).collect())
        }
        v1::MultiSelectItems::String(strings) => Some(
            strings
                .values
                .iter()
                .map(|value| ElicitationChoice {
                    value: value.clone(),
                    title: value.clone(),
                    description: None,
                })
                .collect(),
        ),
        _ => None,
    }
}

pub(crate) fn enum_option_choice(option: &v1::EnumOption) -> ElicitationChoice {
    ElicitationChoice {
        value: option.value.clone(),
        title: option.title.clone(),
        description: option.description.clone(),
    }
}

/// Is it any "Other" free input field attached to the selection field (determined by the shared mark of `_meta`)?
/// A string with options is treated as a selection field even if it has a mark (a defense that does not discard just the mark).
pub(crate) fn is_custom_answer_field(schema: &v1::StringPropertySchema) -> bool {
    if schema.one_of.is_some() || schema.enum_values.is_some() {
        return false;
    }
    schema
        .meta
        .as_ref()
        .is_some_and(|meta| meta.contains_key(CUSTOM_ANSWER_META_KEY))
}

/// Subagent step parent (O17): `_meta.claudeCode.parentToolUseId`. Assume that there are no empty characters.
pub(crate) fn subagent_parent(meta: Option<&v1::Meta>) -> Option<String> {
    meta?
        .get("claudeCode")?
        .get("parentToolUseId")?
        .as_str()
        .filter(|parent| !parent.is_empty())
        .map(str::to_string)
}

/// Transmit `session/request_elicitation` (question with multiple choice) to UI and respond. form and all fields are
/// Flows [`AgentEvent::ElicitationRequest`] only when there is a single selection, and returns the UI selection with Accept. Not compatible
/// Decline the form (including text, etc.) immediately without displaying it on the UI. Decline when the UI drops the sender.
pub(crate) async fn handle_elicitation_request(
    request: v1::CreateElicitationRequest,
    responder: acp::Responder<v1::CreateElicitationResponse>,
    event_tx: &mpsc::UnboundedSender<AgentEvent>,
) -> Result<(), acp::Error> {
    let fields = match &request.mode {
        v1::ElicitationMode::Form(form) => simplify_elicitation_form(&form.requested_schema),
        _ => None,
    };
    let Some(fields) = fields else {
        return responder.respond(v1::CreateElicitationResponse::new(
            v1::ElicitationAction::Decline,
        ));
    };

    // Response type is determined by field type (single selection = string / multiple selection = array of string).
    // Fields will be passed to the event and released, so we will only handle the name → multiple selection first.
    let multi_fields: std::collections::BTreeSet<String> = fields
        .iter()
        .filter(|field| field.multi)
        .map(|field| field.name.clone())
        .collect();

    let (respond_tx, mut respond_rx) = mpsc::unbounded::<Option<Vec<(String, Vec<String>)>>>();
    event_tx
        .unbounded_send(AgentEvent::ElicitationRequest {
            message: request.message.clone(),
            fields,
            respond: respond_tx,
        })
        .ok();

    // Wait for user's decision. Some(selection group)=Accept / None or drop=Decline.
    let action = match respond_rx.next().await.flatten() {
        Some(selections) => {
            let content: std::collections::BTreeMap<String, v1::ElicitationContentValue> =
                selections
                    .into_iter()
                    .map(|(name, values)| {
                        // For multiple selections, return an array even if only one is selected (according to the schema type).
                        let value = if multi_fields.contains(&name) {
                            v1::ElicitationContentValue::StringArray(values)
                        } else {
                            v1::ElicitationContentValue::from(
                                values.into_iter().next().unwrap_or_default(),
                            )
                        };
                        (name, value)
                    })
                    .collect();
            v1::ElicitationAction::Accept(v1::ElicitationAcceptAction::new().content(content))
        }
        None => v1::ElicitationAction::Decline,
    };
    responder.respond(v1::CreateElicitationResponse::new(action))
}
