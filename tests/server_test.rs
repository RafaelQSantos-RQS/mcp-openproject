use mcp_openproject::client::OpenProjectClient;
use mcp_openproject::config::Config;
use mcp_openproject::server::OpenProjectServer;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::ContentBlock;
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[test]
fn test_server_registers_all_tools() {
    let config = Config::new("https://example.com".into(), "test-key".into()).unwrap();
    let client = OpenProjectClient::new(config).unwrap();
    let server = OpenProjectServer::new(client);

    let tools = server.router().list_all();
    assert_eq!(tools.len(), 40);

    let names: Vec<&str> = tools.iter().map(|t| t.name.as_ref()).collect();
    assert!(names.contains(&"list_users"));
    assert!(names.contains(&"list_roles"));
    assert!(names.contains(&"delete_work_package"));
    assert!(names.contains(&"list_projects"));
    assert!(names.contains(&"get_project"));
    assert!(names.contains(&"create_project"));
    assert!(names.contains(&"update_project"));
    assert!(names.contains(&"get_project_schema"));
    assert!(names.contains(&"search_work_packages"));
    assert!(names.contains(&"get_work_package"));
    assert!(names.contains(&"create_work_package"));
    assert!(names.contains(&"update_work_package"));
    assert!(names.contains(&"list_types"));
    assert!(names.contains(&"list_project_types"));
    assert!(names.contains(&"list_statuses"));
    assert!(names.contains(&"list_priorities"));
    assert!(names.contains(&"get_current_user"));
    assert!(names.contains(&"list_project_assignees"));
    assert!(names.contains(&"add_project_member"));
    assert!(names.contains(&"list_project_members"));
    assert!(names.contains(&"update_project_member"));
    assert!(names.contains(&"delete_project_member"));
    assert!(names.contains(&"list_time_entry_activities"));
    assert!(names.contains(&"list_time_entries"));
    assert!(names.contains(&"log_time"));
    assert!(names.contains(&"update_time_entry"));
    assert!(names.contains(&"delete_time_entry"));
    assert!(names.contains(&"list_sprints"));
    assert!(names.contains(&"get_sprint"));
    assert!(names.contains(&"list_backlog_buckets"));
    assert!(names.contains(&"create_version"));
    assert!(names.contains(&"list_versions"));
    assert!(names.contains(&"get_version"));
    assert!(names.contains(&"get_work_package_schema"));
    assert!(names.contains(&"get_custom_option"));
    assert!(names.contains(&"add_work_package_comment"));
    assert!(names.contains(&"list_work_package_activities"));
    assert!(names.contains(&"list_relations"));
    assert!(names.contains(&"create_relation"));
    assert!(names.contains(&"delete_relation"));
}

#[tokio::test]
async fn test_server_list_types_tool() {
    let mock_server = MockServer::start().await;

    let types_body = json!({
        "_type": "Collection",
        "total": 2,
        "count": 2,
        "_embedded": {
            "elements": [
                {
                    "id": 1,
                    "name": "Task",
                    "color": "#0000ff",
                    "isDefault": true,
                    "isMilestone": false
                },
                {
                    "id": 2,
                    "name": "Bug",
                    "color": "#ff0000",
                    "isDefault": false,
                    "isMilestone": false
                }
            ]
        }
    });

    Mock::given(method("GET"))
        .and(path("/api/v3/types"))
        .respond_with(ResponseTemplate::new(200).set_body_json(types_body))
        .mount(&mock_server)
        .await;

    let config = Config::new(mock_server.uri(), "token".into()).unwrap();
    let client = OpenProjectClient::new(config).unwrap();
    let server = OpenProjectServer::new(client);

    let result = server
        .list_types(Parameters(Default::default()))
        .await
        .unwrap();

    assert_eq!(result.is_error, Some(false));
    assert!(result.structured_content.is_some());
    let json_val = result.structured_content.unwrap();
    assert_eq!(json_val[0]["name"], "Task");
    assert_eq!(json_val[1]["name"], "Bug");
}

#[tokio::test]
async fn test_server_error_translates_to_tool_error() {
    let mock_server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/api/v3/work_packages/999"))
        .respond_with(ResponseTemplate::new(404).set_body_string("Work package not found"))
        .mount(&mock_server)
        .await;

    let config = Config::new(mock_server.uri(), "token".into()).unwrap();
    let client = OpenProjectClient::new(config).unwrap();
    let server = OpenProjectServer::new(client);

    let result = server
        .get_work_package(Parameters(
            mcp_openproject::server::tools::GetWorkPackageParams { id: 999 },
        ))
        .await
        .unwrap();

    assert_eq!(result.is_error, Some(true));
    match &result.content[0] {
        ContentBlock::Text(t) => {
            assert!(t.text.contains("Failed to get work package #999"));
        }
        _ => panic!("Expected text content"),
    }
}

#[tokio::test]
async fn test_server_get_current_user_tool() {
    let mock_server = MockServer::start().await;

    let user_body = json!({
        "_type": "User",
        "id": 8,
        "name": "Rafael Queiroz Santos",
        "login": "rafael_qsantos",
        "admin": true,
        "email": "rafael.santos@fieb.org.br",
        "status": "active"
    });

    Mock::given(method("GET"))
        .and(path("/api/v3/users/me"))
        .respond_with(ResponseTemplate::new(200).set_body_json(user_body))
        .mount(&mock_server)
        .await;

    let config = Config::new(mock_server.uri(), "token".into()).unwrap();
    let client = OpenProjectClient::new(config).unwrap();
    let server = OpenProjectServer::new(client);

    let result = server
        .get_current_user(Parameters(Default::default()))
        .await
        .unwrap();

    assert_eq!(result.is_error, Some(false));
    assert!(result.structured_content.is_some());
    let json_val = result.structured_content.unwrap();
    assert_eq!(json_val["id"], 8);
    assert_eq!(json_val["name"], "Rafael Queiroz Santos");
    assert_eq!(json_val["admin"], true);
}

#[test]
fn test_add_project_member_params_rejects_unknown_fields() {
    use mcp_openproject::server::tools::AddProjectMemberParams;

    let legacy_payload = json!({
        "project_id": 1,
        "user_id": 2,
        "role_id": 9
    });
    let err = serde_json::from_value::<AddProjectMemberParams>(legacy_payload).unwrap_err();
    assert!(err.to_string().contains("unknown field"));

    let valid_payload = json!({
        "project_id": 1,
        "user_id": 2,
        "role_ids": [9, 11]
    });
    let params = serde_json::from_value::<AddProjectMemberParams>(valid_payload).unwrap();
    assert_eq!(params.project_id, 1);
    assert_eq!(params.user_id, 2);
    assert_eq!(params.role_ids, Some(vec![9, 11]));

    let default_payload = json!({
        "project_id": 1,
        "user_id": 2
    });
    let default_params = serde_json::from_value::<AddProjectMemberParams>(default_payload).unwrap();
    assert_eq!(default_params.role_ids, None);
}

#[test]
fn test_membership_management_params_reject_unknown_fields() {
    use mcp_openproject::server::tools::{
        DeleteProjectMemberParams, ListProjectMembersParams, UpdateProjectMemberParams,
    };

    let err = serde_json::from_value::<ListProjectMembersParams>(json!({
        "project_id": 10,
        "extra": true
    }))
    .unwrap_err();
    assert!(err.to_string().contains("unknown field"));

    let valid_list = serde_json::from_value::<ListProjectMembersParams>(json!({
        "project_id": 10
    }))
    .unwrap();
    assert_eq!(valid_list.project_id, 10);

    let err = serde_json::from_value::<UpdateProjectMemberParams>(json!({
        "membership_id": 45,
        "role_ids": [9, 11],
        "extra": true
    }))
    .unwrap_err();
    assert!(err.to_string().contains("unknown field"));

    let valid_update = serde_json::from_value::<UpdateProjectMemberParams>(json!({
        "membership_id": 45,
        "role_ids": [9, 11]
    }))
    .unwrap();
    assert_eq!(valid_update.membership_id, 45);
    assert_eq!(valid_update.role_ids, vec![9, 11]);

    let err = serde_json::from_value::<DeleteProjectMemberParams>(json!({
        "membership_id": 45,
        "extra": true
    }))
    .unwrap_err();
    assert!(err.to_string().contains("unknown field"));

    let valid_delete = serde_json::from_value::<DeleteProjectMemberParams>(json!({
        "membership_id": 45
    }))
    .unwrap();
    assert_eq!(valid_delete.membership_id, 45);
}

#[test]
fn test_all_tools_have_strict_schemas_and_documentation() {
    let config = Config::new("https://example.com".into(), "test-key".into()).unwrap();
    let client = OpenProjectClient::new(config).unwrap();
    let server = OpenProjectServer::new(client);

    let tools = server.router().list_all();
    assert_eq!(tools.len(), 40);

    for tool in &tools {
        let name = tool.name.as_ref();

        let desc = tool
            .description
            .as_deref()
            .unwrap_or_default()
            .trim();
        assert!(
            !desc.is_empty(),
            "Tool '{name}' must have a non-empty description"
        );

        assert_eq!(
            tool.input_schema.get("additionalProperties"),
            Some(&json!(false)),
            "Tool '{name}' must set additionalProperties: false via #[serde(deny_unknown_fields)]"
        );

        if let Some(props) = tool
            .input_schema
            .get("properties")
            .and_then(|v| v.as_object())
        {
            for (prop_name, prop_schema) in props {
                let prop_desc = prop_schema
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .trim();
                assert!(
                    !prop_desc.is_empty(),
                    "Tool '{name}' property '{prop_name}' must have a non-empty description"
                );
            }
        }
    }
}

#[test]
fn test_work_package_params_reject_unknown_fields() {
    use mcp_openproject::server::tools::{CreateWorkPackageParams, UpdateWorkPackageParams};

    let err = serde_json::from_value::<CreateWorkPackageParams>(json!({
        "project_id": 1,
        "type_id": 1,
        "subject": "Test",
        "estimated_hours": 2
    }))
    .unwrap_err();
    assert!(err.to_string().contains("unknown field"));

    let valid_create = serde_json::from_value::<CreateWorkPackageParams>(json!({
        "project_id": 1,
        "type_id": 1,
        "subject": "Test",
        "estimated_time": "PT1H"
    }))
    .unwrap();
    assert_eq!(valid_create.estimated_time.as_deref(), Some("PT1H"));

    let err = serde_json::from_value::<UpdateWorkPackageParams>(json!({
        "id": 10,
        "estimated_hours": "PT10M"
    }))
    .unwrap_err();
    assert!(err.to_string().contains("unknown field"));

    let valid_update = serde_json::from_value::<UpdateWorkPackageParams>(json!({
        "id": 10,
        "estimated_time": "PT10M"
    }))
    .unwrap();
    assert_eq!(valid_update.estimated_time.as_deref(), Some("PT10M"));
}
