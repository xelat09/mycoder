use super::*;

fn tool(name: &str) -> ConnectorTool {
    ConnectorTool {
        name: name.to_string(),
        access: ToolAccess::Read,
    }
}

#[test]
fn a_group_shows_a_level_only_when_every_tool_agrees() {
    let (first, second) = (tool("get_thread"), tool("search_threads"));
    let tools = vec![&first, &second];
    assert_eq!(
        group_level(None, &tools),
        Some(ConnectorToolLevel::Ask),
        "Ask when unset"
    );
    let mut setting = ConnectorSetting::default();
    setting
        .tools
        .insert("get_thread".to_string(), ConnectorToolLevel::Allow);
    assert_eq!(group_level(Some(&setting), &tools), None, "mixed");
    setting
        .tools
        .insert("search_threads".to_string(), ConnectorToolLevel::Allow);
    assert_eq!(
        group_level(Some(&setting), &tools),
        Some(ConnectorToolLevel::Allow)
    );
}
