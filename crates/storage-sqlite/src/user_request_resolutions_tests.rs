#[cfg(test)]
mod tests {
    use super::*;

    fn request(mode: &str, kind: &str, schema: Option<&str>) -> CurrentRequest {
        CurrentRequest {
            status: "PENDING".to_owned(),
            kind: kind.to_owned(),
            interaction_mode: mode.to_owned(),
            response_schema_json: schema.map(str::to_owned),
            choices_json: "[]".to_owned(),
            expires_at: None,
            version: 1,
            conversation_id: None,
            conversation_turn_id: None,
            task_id: Some("task-1".to_owned()),
            attempt_id: None,
            agent_session_id: "session-1".to_owned(),
        }
    }

    #[test]
    fn external_authorization_accepts_only_the_bounded_action_enum() {
        let request = request("EXTERNAL_URL", "EXTERNAL_AUTHORIZATION", None);
        for action in ["accept", "decline", "cancel"] {
            assert!(validate_response(&request, &json!({"action": action})).is_ok());
        }
        for response in [
            json!({"action":"accept", "url":"https://attacker.invalid"}),
            json!({"action":"open", "url":"https://attacker.invalid"}),
            json!("accept"),
        ] {
            assert!(matches!(
                validate_response(&request, &response),
                Err(StoreError::Invalid(_))
            ));
        }
    }

    #[test]
    fn form_response_must_match_the_pinned_bounded_schema() {
        let request = request(
            "FORM",
            "DECISION",
            Some(
                r#"{"type":"object","required":["choice"],"properties":{"choice":{"type":"string","enum":["yes","no"]}},"additionalProperties":false}"#,
            ),
        );
        assert!(validate_response(&request, &json!({"choice":"yes"})).is_ok());
        assert!(matches!(
            validate_response(&request, &json!({"choice":"maybe"})),
            Err(StoreError::Invalid(_))
        ));
        assert!(matches!(
            validate_response(&request, &json!({"choice":"yes", "extra":true})),
            Err(StoreError::Invalid(_))
        ));
        assert!(matches!(
            validate_response(&request, &json!({})),
            Err(StoreError::Invalid(_))
        ));
    }

    #[test]
    fn unsupported_or_secret_bearing_form_contracts_fail_closed() {
        let unsupported = request(
            "FORM",
            "QUESTION",
            Some(r#"{"type":"string","pattern":"^[a-z]+$"}"#),
        );
        assert!(matches!(
            validate_response(&unsupported, &json!("answer")),
            Err(StoreError::Invalid(code)) if code == "PROVIDER_INPUT_UNSUPPORTED"
        ));

        let sensitive_schema = request(
            "FORM",
            "QUESTION",
            Some(r#"{"type":"object","properties":{"api_token":{"type":"string"}}}"#),
        );
        assert!(matches!(
            validate_response(&sensitive_schema, &json!({"api_token":"ordinary text"})),
            Err(StoreError::Invalid(code)) if code == "SENSITIVE_INPUT_UNSUPPORTED"
        ));

        let response = request("FORM", "QUESTION", None);
        assert!(matches!(
            validate_response(&response, &json!({"note":"my password is abc"})),
            Err(StoreError::Invalid(code)) if code == "SENSITIVE_INPUT_UNSUPPORTED"
        ));
    }

    #[test]
    fn response_depth_and_size_are_bounded_before_persistence() {
        let deeply_nested =
            (0..=MAX_RESPONSE_VALUE_DEPTH).fold(json!(null), |value, _| json!([value]));
        assert!(matches!(
            validate_json_value_depth(&deeply_nested, 0),
            Err(StoreError::Invalid(code)) if code == "USER_REQUEST_RESPONSE_TOO_LARGE"
        ));
        assert!(matches!(
            validate_json_value_depth(&json!({"ok":"yes"}), 0),
            Ok(())
        ));
    }

    #[test]
    fn choice_id_resolves_only_to_a_unique_stored_value_without_returning_other_choices() {
        let stored = r#"[
            {"choice_id":"yes-1","label":"Yes","description":null,"value":{"answer":"yes"}},
            {"choice_id":"no-1","label":"No","description":"No thanks","value":{"answer":"no"}}
        ]"#;
        assert_eq!(
            resolve_choice_value(stored, "yes-1").expect("known choice resolves"),
            json!({"answer":"yes"})
        );
        assert!(matches!(
            resolve_choice_value(stored, "unknown"),
            Err(StoreError::Invalid(_))
        ));
        assert!(matches!(
            resolve_choice_value(
                r#"[{"choice_id":"same","value":"a"},{"choice_id":"same","value":"b"}]"#,
                "same"
            ),
            Err(StoreError::Integrity(_))
        ));
    }
}
