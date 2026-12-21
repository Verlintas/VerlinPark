use super::*;

#[test]
fn journal_result_redacts_secret_text_without_losing_failure_contract() {
    let output = ToolOutput::error_coded(
        "local_http",
        crate::tooling::errors::ToolErrorCode::TOOL_FAILED,
        "request failed: Authorization: Bearer sk_live_1234567890abcdef",
    );
    let value = bounded_tool_result(&output);
    assert_eq!(value["is_error"], true);
    assert_eq!(value["error_code"], "TOOL_FAILED");
    let content = value["content"].as_str().unwrap();
    assert!(!content.contains("sk_live_1234567890abcdef"), "{content}");
}
