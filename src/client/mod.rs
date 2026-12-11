pub mod duration;
pub mod error;
pub mod filters;
pub mod models;

use crate::config::Config;
use duration::parse_duration;
use error::OpenProjectError;
use filters::{TimeEntryFilterBuilder, WorkPackageFilterBuilder};
use models::{
    ActivitySummary, BacklogBucketSummary, CreateProjectRequest, CreateRelationRequest,
    CreateTimeEntryRequest, CreateVersionRequest, CreateWorkPackageRequest, CustomFieldSchema,
    CustomOptionSummary, HalActivity, HalBacklogBucket, HalCollection, HalCustomOption,
    HalMembership, HalPriority, HalProject, HalRelation, HalRole, HalSprint, HalStatus,
    HalTimeEntry, HalTimeEntryActivity, HalType, HalUser, HalVersion, HalWorkPackage,
    MembershipSummary, PaginatedResponse, PrioritySummary, ProjectSchemaSummary, ProjectSummary,
    RelationSummary, RoleSummary, SprintSummary, StatusSummary, TimeEntryActivitySummary,
    TimeEntrySummary, TypeSummary, UpdateProjectRequest, UpdateTimeEntryRequest,
    UpdateWorkPackageRequest, UserSummary, VersionSummary, WorkPackageSchemaSummary,
    WorkPackageSummary,
};
use reqwest::{Method, RequestBuilder, Response, header};
use serde_json::json;
use std::collections::HashMap;
use tracing::{debug, info};

#[derive(Debug, Clone)]
pub struct OpenProjectClient {
    http: reqwest::Client,
    pub config: Config,
}

impl OpenProjectClient {
    pub fn new(config: Config) -> Result<Self, OpenProjectError> {
        let mut headers = header::HeaderMap::new();
        headers.insert(
            header::ACCEPT,
            header::HeaderValue::from_static("application/hal+json, application/json"),
        );
        headers.insert(
            header::USER_AGENT,
            header::HeaderValue::from_static(concat!(
                "mcp-openproject/",
                env!("CARGO_PKG_VERSION")
            )),
        );

        let http = reqwest::Client::builder()
            .default_headers(headers)
            .build()?;

        Ok(Self { http, config })
    }

    /// Internal request builder helper applying basic authentication
    fn request(&self, method: Method, endpoint: &str) -> RequestBuilder {
        let full_url = self.config.api_v3_url(endpoint);
        self.http
            .request(method, &full_url)
            .basic_auth("apikey", Some(&self.config.api_key))
    }

    /// Helper to process responses and handle error translation
    async fn handle_response(response: Response) -> Result<String, OpenProjectError> {
        let status = response.status();
        let body = response.text().await?;

        if !status.is_success() {
            debug!(
                "OpenProject API returned non-success status {}: {}",
                status, body
            );
            return Err(OpenProjectError::from_response(status, &body));
        }

        Ok(body)
    }

    /// Tests connection by querying root /api/v3
    pub async fn test_connection(&self) -> Result<serde_json::Value, OpenProjectError> {
        info!("Pinging OpenProject API at {}", self.config.base_url);
        let resp = self.request(Method::GET, "").send().await?;
        let body = Self::handle_response(resp).await?;
        let json_val: serde_json::Value = serde_json::from_str(&body)?;
        Ok(json_val)
    }

    /// Lists projects with pagination and optional parent project filter
    pub async fn list_projects(
        &self,
        page: usize,
        page_size: usize,
        parent_id: Option<i64>,
    ) -> Result<PaginatedResponse<ProjectSummary>, OpenProjectError> {
        let page = page.max(1);
        let page_size = page_size.clamp(1, 100);

        let mut req = self.request(Method::GET, "projects").query(&[
            ("offset", page.to_string()),
            ("pageSize", page_size.to_string()),
        ]);

        if let Some(pid) = parent_id {
            let filter = json!([{
                "parent": {
                    "operator": "=",
                    "values": [pid.to_string()]
                }
            }]);
            req = req.query(&[("filters", filter.to_string())]);
        }

        let resp = req.send().await?;

        let body = Self::handle_response(resp).await?;
        let col: HalCollection<HalProject> = serde_json::from_str(&body)?;

        Ok(PaginatedResponse {
            total: col.total,
            page,
            page_size,
            items: col.embedded.elements.into_iter().map(Into::into).collect(),
        })
    }

    /// Retrieves project details by numeric ID or string identifier
    pub async fn get_project(
        &self,
        id_or_identifier: &str,
    ) -> Result<ProjectSummary, OpenProjectError> {
        let path = format!("projects/{}", id_or_identifier.trim());
        let resp = self.request(Method::GET, &path).send().await?;
        let body = Self::handle_response(resp).await?;
        let project: HalProject = serde_json::from_str(&body)?;
        Ok(project.into())
    }

    /// Updates an existing project's description, status, status explanation, name, etc.
    pub async fn update_project(
        &self,
        req: UpdateProjectRequest,
    ) -> Result<ProjectSummary, OpenProjectError> {
        let mut body = json!({});

        if let Some(name) = req.name {
            body["name"] = json!(name);
        }

        if let Some(identifier) = req.identifier {
            body["identifier"] = json!(identifier);
        }

        if let Some(desc) = req.description {
            body["description"] = json!({ "raw": desc });
        }

        if let Some(explanation) = req.status_explanation {
            body["statusExplanation"] = json!({ "raw": explanation });
        }

        if let Some(pub_flag) = req.public {
            body["public"] = json!(pub_flag);
        }

        if let Some(active) = req.active {
            body["active"] = json!(active);
        }

        let mut links = serde_json::Map::new();
        if let Some(status_input) = req.status {
            links.insert("status".into(), Self::project_status_link(&status_input));
        }

        if let Some(parent_id) = req.parent_id {
            links.insert(
                "parent".into(),
                if parent_id > 0 {
                    json!({ "href": format!("/api/v3/projects/{parent_id}") })
                } else {
                    json!({ "href": null })
                },
            );
        }

        if !links.is_empty() {
            body["_links"] = serde_json::Value::Object(links);
        }

        if let Some(fields) = req.custom_fields {
            let fields = self.resolve_project_custom_fields(fields).await?;
            Self::apply_custom_fields(&mut body, fields);
        }

        let path = format!("projects/{}", req.id_or_identifier.trim());
        let resp = self
            .request(Method::PATCH, &path)
            .header(header::CONTENT_TYPE, "application/json")
            .json(&body)
            .send()
            .await?;

        let resp_body = Self::handle_response(resp).await?;
        let project: HalProject = serde_json::from_str(&resp_body)?;
        Ok(project.into())
    }

    /// Creates a new project (POST /api/v3/projects)
    pub async fn create_project(
        &self,
        req: CreateProjectRequest,
    ) -> Result<ProjectSummary, OpenProjectError> {
        let mut body = json!({
            "name": req.name,
            "identifier": req.identifier,
            "public": req.public.unwrap_or(false),
        });

        if let Some(desc) = req.description {
            body["description"] = json!({ "raw": desc });
        }

        if let Some(parent_id) = req.parent_id {
            body["_links"] = json!({
                "parent": { "href": format!("/api/v3/projects/{parent_id}") }
            });
        }

        if let Some(fields) = req.custom_fields {
            let fields = self.resolve_project_custom_fields(fields).await?;
            Self::apply_custom_fields(&mut body, fields);
        }

        let resp = self
            .request(Method::POST, "projects")
            .header(header::CONTENT_TYPE, "application/json")
            .json(&body)
            .send()
            .await?;

        let resp_body = Self::handle_response(resp).await?;
        let project: HalProject = serde_json::from_str(&resp_body)?;
        Ok(project.into())
    }

    /// Lists or searches work packages matching filter criteria
    pub async fn search_work_packages(
        &self,
        filter: &WorkPackageFilterBuilder,
        page: usize,
        page_size: usize,
    ) -> Result<PaginatedResponse<WorkPackageSummary>, OpenProjectError> {
        let page = page.max(1);
        let page_size = page_size.clamp(1, 100);

        let mut req = self.request(Method::GET, "work_packages").query(&[
            ("offset", page.to_string()),
            ("pageSize", page_size.to_string()),
        ]);

        if let Some(query_str) = filter.to_query_string() {
            req = req.query(&[("filters", query_str)]);
        }

        let resp = req.send().await?;
        let body = Self::handle_response(resp).await?;
        let col: HalCollection<HalWorkPackage> = serde_json::from_str(&body)?;

        Ok(PaginatedResponse {
            total: col.total,
            page,
            page_size,
            items: col.embedded.elements.into_iter().map(Into::into).collect(),
        })
    }

    /// Retrieves full details of a work package by ID
    pub async fn get_work_package(&self, id: i64) -> Result<WorkPackageSummary, OpenProjectError> {
        let path = format!("work_packages/{}", id);
        let resp = self.request(Method::GET, &path).send().await?;
        let body = Self::handle_response(resp).await?;
        let wp: HalWorkPackage = serde_json::from_str(&body)?;
        Ok(wp.into())
    }

    /// Creates a new work package in a project
    pub async fn create_work_package(
        &self,
        req: CreateWorkPackageRequest,
    ) -> Result<WorkPackageSummary, OpenProjectError> {
        let mut links = serde_json::Map::new();
        links.insert(
            "type".into(),
            json!({ "href": format!("/api/v3/types/{}", req.type_id) }),
        );

        if let Some(sid) = req.status_id {
            links.insert(
                "status".into(),
                json!({ "href": format!("/api/v3/statuses/{}", sid) }),
            );
        }

        if let Some(pid) = req.priority_id {
            links.insert(
                "priority".into(),
                json!({ "href": format!("/api/v3/priorities/{}", pid) }),
            );
        }

        if let Some(aid) = req.assignee_id {
            links.insert(
                "assignee".into(),
                json!({ "href": format!("/api/v3/users/{}", aid) }),
            );
        }

        if let Some(parent_id) = req.parent_id {
            links.insert(
                "parent".into(),
                json!({ "href": format!("/api/v3/work_packages/{}", parent_id) }),
            );
        }

        Self::insert_optional_id_link(&mut links, "sprint", "sprints", req.sprint_id);
        Self::insert_optional_id_link(
            &mut links,
            "backlogBucket",
            "backlog_buckets",
            req.backlog_bucket_id,
        );
        Self::insert_optional_id_link(&mut links, "version", "versions", req.version_id);

        let mut body = json!({
            "subject": req.subject,
            "_links": links,
        });

        if let Some(desc) = req.description {
            body["description"] = json!({ "raw": desc });
        }

        if let Some(sd) = req.start_date {
            body["startDate"] = json!(sd);
        }

        if let Some(dd) = req.due_date {
            body["dueDate"] = json!(dd);
        }

        if let Some(pd) = req.percentage_done {
            body["percentageDone"] = json!(pd);
        }

        if let Some(et) = req.estimated_time {
            let parsed = parse_duration(&et).map_err(OpenProjectError::Validation)?;
            body["estimatedTime"] = json!(parsed);
        }

        if let Some(rt) = req.remaining_time {
            let parsed = parse_duration(&rt).map_err(OpenProjectError::Validation)?;
            body["remainingTime"] = json!(parsed);
        }

        if let Some(fields) = req.custom_fields {
            let fields = if Self::needs_schema_resolution(&fields) {
                let schema = self
                    .get_work_package_schema(req.project_id, Some(req.type_id), false)
                    .await?;
                Self::resolve_custom_fields_with_schema(fields, &schema.custom_fields)?
            } else {
                fields
            };
            Self::apply_custom_fields(&mut body, fields);
        }

        let path = format!("projects/{}/work_packages", req.project_id);
        let resp = self
            .request(Method::POST, &path)
            .header(header::CONTENT_TYPE, "application/json")
            .json(&body)
            .send()
            .await?;

        let resp_body = Self::handle_response(resp).await?;
        let wp: HalWorkPackage = serde_json::from_str(&resp_body)?;
        Ok(wp.into())
    }

    /// Updates a work package, automatically fetching lockVersion if omitted
    pub async fn update_work_package(
        &self,
        req: UpdateWorkPackageRequest,
    ) -> Result<WorkPackageSummary, OpenProjectError> {
        // Auto-fetch lock_version if not provided
        let mut fetched_wp: Option<WorkPackageSummary> = None;
        let current_lock_version = match req.lock_version {
            Some(v) => v,
            None => {
                debug!(
                    "lock_version omitted for work package {}, fetching current version...",
                    req.id
                );
                let current = self.get_work_package(req.id).await?;
                let lv = current.lock_version;
                fetched_wp = Some(current);
                lv
            }
        };

        let resolved_custom_fields = match req.custom_fields {
            Some(fields) if Self::needs_schema_resolution(&fields) => {
                let (wp_project_id, wp_type_id) = if let Some(ref wp) = fetched_wp {
                    (wp.project_id, wp.type_id)
                } else if req.project_id.is_some() && req.type_id.is_some() {
                    (None, None)
                } else {
                    debug!(
                        "Fetching work package {} to resolve custom_fields schema...",
                        req.id
                    );
                    let current = self.get_work_package(req.id).await?;
                    (current.project_id, current.type_id)
                };

                let effective_project_id = req.project_id.or(wp_project_id);
                let effective_type_id = req.type_id.or(wp_type_id);

                if let Some(project_id) = effective_project_id {
                    let schema = self
                        .get_work_package_schema(project_id, effective_type_id, false)
                        .await?;
                    Some(Self::resolve_custom_fields_with_schema(
                        fields,
                        &schema.custom_fields,
                    )?)
                } else {
                    Some(fields)
                }
            }
            other => other,
        };

        let mut body = json!({
            "lockVersion": current_lock_version,
        });

        if let Some(sub) = req.subject {
            body["subject"] = json!(sub);
        }

        if let Some(desc) = req.description {
            body["description"] = json!({ "raw": desc });
        }

        if let Some(sd) = req.start_date {
            body["startDate"] = json!(sd);
        }

        if let Some(dd) = req.due_date {
            body["dueDate"] = json!(dd);
        }

        if let Some(pd) = req.percentage_done {
            body["percentageDone"] = json!(pd);
        }

        if let Some(et) = req.estimated_time {
            let parsed = parse_duration(&et).map_err(OpenProjectError::Validation)?;
            body["estimatedTime"] = json!(parsed);
        }

        if let Some(rt) = req.remaining_time {
            let parsed = parse_duration(&rt).map_err(OpenProjectError::Validation)?;
            body["remainingTime"] = json!(parsed);
        }

        if let Some(comment) = req.comment {
            body["comment"] = json!({ "raw": comment });
        }

        let mut links = serde_json::Map::new();
        if let Some(pid) = req.project_id {
            links.insert(
                "project".into(),
                json!({ "href": format!("/api/v3/projects/{pid}") }),
            );
        }

        if let Some(tid) = req.type_id {
            links.insert(
                "type".into(),
                json!({ "href": format!("/api/v3/types/{}", tid) }),
            );
        }

        if let Some(sid) = req.status_id {
            links.insert(
                "status".into(),
                json!({ "href": format!("/api/v3/statuses/{}", sid) }),
            );
        }

        if let Some(pid) = req.priority_id {
            links.insert(
                "priority".into(),
                json!({ "href": format!("/api/v3/priorities/{}", pid) }),
            );
        }

        if let Some(aid) = req.assignee_id {
            links.insert(
                "assignee".into(),
                json!({ "href": format!("/api/v3/users/{}", aid) }),
            );
        }

        if let Some(parent_id) = req.parent_id {
            links.insert(
                "parent".into(),
                json!({ "href": format!("/api/v3/work_packages/{}", parent_id) }),
            );
        }

        Self::insert_optional_id_link(&mut links, "sprint", "sprints", req.sprint_id);
        Self::insert_optional_id_link(
            &mut links,
            "backlogBucket",
            "backlog_buckets",
            req.backlog_bucket_id,
        );
        Self::insert_optional_id_link(&mut links, "version", "versions", req.version_id);

        if !links.is_empty() {
            body["_links"] = serde_json::Value::Object(links);
        }

        if let Some(fields) = resolved_custom_fields {
            Self::apply_custom_fields(&mut body, fields);
        }

        let path = format!("work_packages/{}", req.id);
        let resp = self
            .request(Method::PATCH, &path)
            .header(header::CONTENT_TYPE, "application/json")
            .json(&body)
            .send()
            .await?;

        let resp_body = Self::handle_response(resp).await?;
        let wp: HalWorkPackage = serde_json::from_str(&resp_body)?;
        Ok(wp.into())
    }

    /// Lists all work package types available in OpenProject
    pub async fn list_types(&self) -> Result<Vec<TypeSummary>, OpenProjectError> {
        let resp = self.request(Method::GET, "types").send().await?;
        let body = Self::handle_response(resp).await?;
        let col: HalCollection<HalType> = serde_json::from_str(&body)?;
        Ok(col.embedded.elements.into_iter().map(Into::into).collect())
    }

    /// Lists work package types available (enabled) in a specific project
    pub async fn list_project_types(
        &self,
        project_id: i64,
    ) -> Result<Vec<TypeSummary>, OpenProjectError> {
        let path = format!("projects/{project_id}/types");
        let resp = self.request(Method::GET, &path).send().await?;
        let body = Self::handle_response(resp).await?;
        let col: HalCollection<HalType> = serde_json::from_str(&body)?;
        Ok(col.embedded.elements.into_iter().map(Into::into).collect())
    }

    /// Lists all work package statuses available in OpenProject
    pub async fn list_statuses(&self) -> Result<Vec<StatusSummary>, OpenProjectError> {
        let resp = self.request(Method::GET, "statuses").send().await?;
        let body = Self::handle_response(resp).await?;
        let col: HalCollection<HalStatus> = serde_json::from_str(&body)?;
        Ok(col.embedded.elements.into_iter().map(Into::into).collect())
    }

    /// Retrieves information about the currently authenticated user (associated with the API key)
    pub async fn get_current_user(&self) -> Result<UserSummary, OpenProjectError> {
        let resp = self.request(Method::GET, "users/me").send().await?;
        let body = Self::handle_response(resp).await?;
        let user: HalUser = serde_json::from_str(&body)?;
        Ok(user.into())
    }

    /// Lists users with pagination and optional query/status filters
    pub async fn list_users(
        &self,
        page: usize,
        page_size: usize,
        query: Option<&str>,
        status: Option<&str>,
    ) -> Result<PaginatedResponse<UserSummary>, OpenProjectError> {
        let page = page.max(1);
        let page_size = page_size.clamp(1, 100);

        let mut req = self.request(Method::GET, "users").query(&[
            ("offset", page.to_string()),
            ("pageSize", page_size.to_string()),
        ]);

        let mut filters = Vec::new();
        if let Some(q) = query.map(str::trim).filter(|s| !s.is_empty()) {
            filters.push(json!({
                "name": {
                    "operator": "~",
                    "values": [q]
                }
            }));
        }
        if let Some(st) = status.map(str::trim).filter(|s| !s.is_empty()) {
            filters.push(json!({
                "status": {
                    "operator": "=",
                    "values": [st]
                }
            }));
        }
        if !filters.is_empty() {
            req = req.query(&[("filters", serde_json::to_string(&filters)?)]);
        }

        let resp = req.send().await?;
        let body = match Self::handle_response(resp).await {
            Ok(b) => b,
            Err(OpenProjectError::Forbidden(msg)) => {
                return Err(OpenProjectError::Forbidden(format!(
                    "{msg} (listing users requires global user-listing permissions in OpenProject)"
                )));
            }
            Err(e) => return Err(e),
        };

        let col: HalCollection<HalUser> = serde_json::from_str(&body)?;
        Ok(PaginatedResponse {
            total: col.total,
            page,
            page_size,
            items: col.embedded.elements.into_iter().map(Into::into).collect(),
        })
    }

    /// Lists all available roles in OpenProject (fetching all pages)
    pub async fn list_roles(&self) -> Result<Vec<RoleSummary>, OpenProjectError> {
        const PAGE_SIZE: usize = 100;
        let mut offset = 1usize;
        let mut roles = Vec::new();

        loop {
            let resp = self
                .request(Method::GET, "roles")
                .query(&[
                    ("offset", offset.to_string()),
                    ("pageSize", PAGE_SIZE.to_string()),
                ])
                .send()
                .await?;
            let body = Self::handle_response(resp).await?;
            let col: HalCollection<HalRole> = serde_json::from_str(&body)?;

            let page_count = col.embedded.elements.len();
            roles.extend(col.embedded.elements.into_iter().map(Into::into));

            if page_count == 0 || roles.len() >= col.total || page_count < PAGE_SIZE {
                break;
            }
            offset += 1;
        }

        Ok(roles)
    }

    /// Lists users available to be assigned to work packages in a specific project
    pub async fn list_project_assignees(
        &self,
        project_id: i64,
    ) -> Result<Vec<UserSummary>, OpenProjectError> {
        let path = format!("projects/{project_id}/available_assignees");
        let resp = self.request(Method::GET, &path).send().await?;
        let body = Self::handle_response(resp).await?;
        let col: HalCollection<HalUser> = serde_json::from_str(&body)?;
        Ok(col.embedded.elements.into_iter().map(Into::into).collect())
    }

    fn build_role_links(role_ids: &[i64]) -> Result<Vec<serde_json::Value>, OpenProjectError> {
        if role_ids.is_empty() {
            return Err(OpenProjectError::Validation(
                "role_ids cannot be empty".into(),
            ));
        }
        Ok(role_ids
            .iter()
            .map(|id| json!({ "href": format!("/api/v3/roles/{id}") }))
            .collect())
    }

    /// Lists all memberships for a project (fetching all pages)
    pub async fn list_project_members(
        &self,
        project_id: i64,
    ) -> Result<Vec<MembershipSummary>, OpenProjectError> {
        const PAGE_SIZE: usize = 100;
        let mut offset = 1usize;
        let mut memberships = Vec::new();
        let filters = json!([
            {
                "project": {
                    "operator": "=",
                    "values": [project_id.to_string()]
                }
            }
        ])
        .to_string();

        loop {
            let resp = self
                .request(Method::GET, "memberships")
                .query(&[
                    ("offset", offset.to_string()),
                    ("pageSize", PAGE_SIZE.to_string()),
                    ("filters", filters.clone()),
                ])
                .send()
                .await?;
            let body = Self::handle_response(resp).await?;
            let col: HalCollection<HalMembership> = serde_json::from_str(&body)?;

            let page_count = col.embedded.elements.len();
            memberships.extend(col.embedded.elements.into_iter().map(Into::into));

            if page_count == 0 || memberships.len() >= col.total || page_count < PAGE_SIZE {
                break;
            }
            offset += 1;
        }

        Ok(memberships)
    }

    /// Adds a user as a member of a project with one or more roles (default role_ids is [9]: Member)
    pub async fn add_project_member(
        &self,
        project_id: i64,
        user_id: i64,
        role_ids: Option<Vec<i64>>,
    ) -> Result<MembershipSummary, OpenProjectError> {
        let role_ids = role_ids.unwrap_or_else(|| vec![9]);
        let roles = Self::build_role_links(&role_ids)?;
        let body = json!({
            "_links": {
                "project": { "href": format!("/api/v3/projects/{project_id}") },
                "principal": { "href": format!("/api/v3/users/{user_id}") },
                "roles": roles
            }
        });

        let resp = self
            .request(Method::POST, "memberships")
            .header(header::CONTENT_TYPE, "application/json")
            .json(&body)
            .send()
            .await?;

        let resp_body = Self::handle_response(resp).await?;
        let membership: HalMembership = serde_json::from_str(&resp_body)?;
        Ok(membership.into())
    }

    /// Updates a project membership's roles (PATCH /api/v3/memberships/{membership_id})
    pub async fn update_project_member(
        &self,
        membership_id: i64,
        role_ids: Vec<i64>,
    ) -> Result<MembershipSummary, OpenProjectError> {
        let roles = Self::build_role_links(&role_ids)?;
        let body = json!({
            "_links": {
                "roles": roles
            }
        });
        let path = format!("memberships/{membership_id}");

        let resp = self
            .request(Method::PATCH, &path)
            .header(header::CONTENT_TYPE, "application/json")
            .json(&body)
            .send()
            .await?;

        let resp_body = Self::handle_response(resp).await?;
        let membership: HalMembership = serde_json::from_str(&resp_body)?;
        Ok(membership.into())
    }

    /// Deletes a project membership by ID (DELETE /api/v3/memberships/{membership_id})
    pub async fn delete_project_member(&self, membership_id: i64) -> Result<(), OpenProjectError> {
        let path = format!("memberships/{membership_id}");
        let resp = self.request(Method::DELETE, &path).send().await?;
        Self::handle_response(resp).await?;
        Ok(())
    }

    /// Lists time entry activities available for a project and/or work package
    pub async fn list_time_entry_activities(
        &self,
        project_id: Option<i64>,
        work_package_id: Option<i64>,
    ) -> Result<Vec<TimeEntryActivitySummary>, OpenProjectError> {
        let mut links = serde_json::Map::new();
        if let Some(wpid) = work_package_id {
            links.insert(
                "workPackage".into(),
                json!({ "href": format!("/api/v3/work_packages/{wpid}") }),
            );
        } else if let Some(pid) = project_id {
            links.insert(
                "project".into(),
                json!({ "href": format!("/api/v3/projects/{pid}") }),
            );
        }

        let mut body = json!({});
        if !links.is_empty() {
            body["_links"] = serde_json::Value::Object(links);
        }

        let resp = self
            .request(Method::POST, "time_entries/form")
            .header(header::CONTENT_TYPE, "application/json")
            .json(&body)
            .send()
            .await?;

        let resp_body = Self::handle_response(resp).await?;
        let form_val: serde_json::Value = serde_json::from_str(&resp_body)?;

        let mut activities = Vec::new();
        if let Some(allowed) = form_val
            .pointer("/_embedded/schema/activity/_embedded/allowedValues")
            .and_then(|v| v.as_array())
        {
            for item in allowed {
                if let Ok(act) = serde_json::from_value::<HalTimeEntryActivity>(item.clone()) {
                    activities.push(act.into());
                }
            }
        }

        Ok(activities)
    }

    /// Logs spent time on a work package
    pub async fn log_time(
        &self,
        req: CreateTimeEntryRequest,
    ) -> Result<TimeEntrySummary, OpenProjectError> {
        let parsed_hours = parse_duration(&req.hours).map_err(OpenProjectError::Validation)?;

        let spent_on = req
            .spent_on
            .unwrap_or_else(|| chrono::Utc::now().format("%Y-%m-%d").to_string());

        let mut body = json!({
            "hours": parsed_hours,
            "spentOn": spent_on,
        });

        if let Some(comment) = req.comment {
            body["comment"] = json!({ "raw": comment });
        }

        let mut links = serde_json::Map::new();
        links.insert(
            "workPackage".into(),
            json!({ "href": format!("/api/v3/work_packages/{}", req.work_package_id) }),
        );

        if let Some(act_id) = req.activity_id {
            links.insert(
                "activity".into(),
                json!({ "href": format!("/api/v3/time_entries/activities/{act_id}") }),
            );
        }

        if let Some(uid) = req.user_id {
            links.insert(
                "user".into(),
                json!({ "href": format!("/api/v3/users/{uid}") }),
            );
        }

        body["_links"] = serde_json::Value::Object(links);

        let resp = self
            .request(Method::POST, "time_entries")
            .header(header::CONTENT_TYPE, "application/json")
            .json(&body)
            .send()
            .await?;

        let resp_body = Self::handle_response(resp).await?;
        let time_entry: HalTimeEntry = serde_json::from_str(&resp_body)?;
        Ok(time_entry.into())
    }

    async fn list_workspace_scoped<H, S>(
        &self,
        endpoint: &str,
        project_id: Option<i64>,
    ) -> Result<Vec<S>, OpenProjectError>
    where
        H: serde::de::DeserializeOwned + Into<S>,
    {
        let mut req = self.request(Method::GET, endpoint);
        if let Some(pid) = project_id {
            let filter = json!([{
                "definingWorkspace": {
                    "operator": "=",
                    "values": [pid.to_string()]
                }
            }]);
            req = req.query(&[("filters", filter.to_string())]);
        }

        let resp = req.send().await?;
        let body = Self::handle_response(resp).await?;
        let col: HalCollection<H> = serde_json::from_str(&body)?;
        Ok(col.embedded.elements.into_iter().map(Into::into).collect())
    }

    /// Lists sprints, optionally filtered by project ID
    pub async fn list_sprints(
        &self,
        project_id: Option<i64>,
    ) -> Result<Vec<SprintSummary>, OpenProjectError> {
        self.list_workspace_scoped::<HalSprint, SprintSummary>("sprints", project_id)
            .await
    }

    /// Lists backlog buckets, optionally scoped to a project ID
    pub async fn list_backlog_buckets(
        &self,
        project_id: Option<i64>,
    ) -> Result<Vec<BacklogBucketSummary>, OpenProjectError> {
        let path = match project_id {
            Some(pid) => format!("projects/{pid}/backlog_buckets"),
            None => "backlog_buckets".to_string(),
        };
        let resp = self.request(Method::GET, &path).send().await?;
        let body = Self::handle_response(resp).await?;
        let col: HalCollection<HalBacklogBucket> = serde_json::from_str(&body)?;
        Ok(col.embedded.elements.into_iter().map(Into::into).collect())
    }

    /// Retrieves details of a specific sprint by ID
    pub async fn get_sprint(&self, id: i64) -> Result<SprintSummary, OpenProjectError> {
        let path = format!("sprints/{id}");
        let resp = self.request(Method::GET, &path).send().await?;
        let body = Self::handle_response(resp).await?;
        let sprint: HalSprint = serde_json::from_str(&body)?;
        Ok(sprint.into())
    }

    /// Creates a new version/milestone for a project
    pub async fn create_version(
        &self,
        req: CreateVersionRequest,
    ) -> Result<VersionSummary, OpenProjectError> {
        let mut links = serde_json::Map::new();
        let project_link = json!({ "href": format!("/api/v3/projects/{}", req.project_id) });
        links.insert("definingProject".into(), project_link.clone());
        links.insert("project".into(), project_link);

        let mut body = json!({
            "name": req.name,
            "_links": links,
        });

        if let Some(desc) = req.description {
            body["description"] = json!({ "raw": desc });
        }

        if let Some(sd) = req.start_date {
            body["startDate"] = json!(sd);
        }

        if let Some(ed) = req.end_date {
            body["endDate"] = json!(ed);
        }

        if let Some(status) = req.status {
            body["status"] = json!(status);
        }

        if let Some(sharing) = req.sharing {
            body["sharing"] = json!(sharing);
        }

        let resp = self
            .request(Method::POST, "versions")
            .header(header::CONTENT_TYPE, "application/json")
            .json(&body)
            .send()
            .await?;

        let resp_body = Self::handle_response(resp).await?;
        let version: HalVersion = serde_json::from_str(&resp_body)?;
        Ok(version.into())
    }

    /// Lists versions, optionally filtered by project ID
    pub async fn list_versions(
        &self,
        project_id: Option<i64>,
    ) -> Result<Vec<VersionSummary>, OpenProjectError> {
        let path = match project_id {
            Some(pid) => format!("projects/{pid}/versions"),
            None => "versions".to_string(),
        };

        let resp = self.request(Method::GET, &path).send().await?;
        let body = Self::handle_response(resp).await?;
        let col: HalCollection<HalVersion> = serde_json::from_str(&body)?;
        Ok(col.embedded.elements.into_iter().map(Into::into).collect())
    }

    /// Retrieves details of a specific version by ID
    pub async fn get_version(&self, id: i64) -> Result<VersionSummary, OpenProjectError> {
        let path = format!("versions/{id}");
        let resp = self.request(Method::GET, &path).send().await?;
        let body = Self::handle_response(resp).await?;
        let version: HalVersion = serde_json::from_str(&body)?;
        Ok(version.into())
    }

    /// Inspects active work package schema (custom fields, types, required flags, and allowed CustomOption values)
    pub async fn get_work_package_schema(
        &self,
        project_id: i64,
        type_id: Option<i64>,
        include_standard_fields: bool,
    ) -> Result<WorkPackageSchemaSummary, OpenProjectError> {
        let mut payload = json!({});
        if let Some(tid) = type_id {
            payload["_links"] = json!({
                "type": { "href": format!("/api/v3/types/{tid}") }
            });
        }

        let path = format!("projects/{project_id}/work_packages/form");
        let resp = self
            .request(Method::POST, &path)
            .header(header::CONTENT_TYPE, "application/json")
            .json(&payload)
            .send()
            .await?;

        let body = Self::handle_response(resp).await?;
        let form_json: serde_json::Value = serde_json::from_str(&body)?;

        let schema_obj = form_json
            .pointer("/_embedded/schema")
            .and_then(|v| v.as_object())
            .ok_or_else(|| {
                OpenProjectError::Validation(
                    "OpenProject form response did not include _embedded.schema".into(),
                )
            })?;

        let (custom_fields, standard_fields) = Self::parse_schema_fields(schema_obj);

        Ok(WorkPackageSchemaSummary {
            project_id,
            type_id,
            custom_fields,
            standard_fields: if include_standard_fields {
                standard_fields
            } else {
                Vec::new()
            },
        })
    }

    /// Fetches the project schema with writable attributes (including required custom fields)
    pub async fn get_project_schema(
        &self,
        include_standard_fields: bool,
    ) -> Result<ProjectSchemaSummary, OpenProjectError> {
        let resp = self.request(Method::GET, "projects/schema").send().await?;
        let body = Self::handle_response(resp).await?;
        let schema: serde_json::Value = serde_json::from_str(&body)?;
        let schema_obj = schema.as_object().ok_or_else(|| {
            OpenProjectError::Validation(
                "OpenProject project schema response was not a JSON object".into(),
            )
        })?;

        let (custom_fields, standard_fields) = Self::parse_schema_fields(schema_obj);

        Ok(ProjectSchemaSummary {
            custom_fields,
            standard_fields: if include_standard_fields {
                standard_fields
            } else {
                Vec::new()
            },
        })
    }

    /// Retrieves details of a specific CustomOption by ID
    pub async fn get_custom_option(
        &self,
        id: i64,
    ) -> Result<CustomOptionSummary, OpenProjectError> {
        let path = format!("custom_options/{id}");
        let resp = self.request(Method::GET, &path).send().await?;
        let body = Self::handle_response(resp).await?;
        let opt: HalCustomOption = serde_json::from_str(&body)?;
        Ok(opt.into())
    }

    /// Maps a friendly project status input to a HAL link value
    fn project_status_link(status_input: &str) -> serde_json::Value {
        let normalized = status_input.trim().to_lowercase();

        if normalized.is_empty()
            || normalized == "none"
            || normalized == "null"
            || normalized == "clear"
        {
            return json!({ "href": null });
        }

        let status_id = match normalized.as_str() {
            "on_track" | "on track" | "ontrack" | "no cronograma" => "on_track",
            "at_risk" | "at risk" | "atrisk" | "em risco" => "at_risk",
            "off_track" | "off track" | "offtrack" | "fora do cronograma" => "off_track",
            "not_started" | "not started" | "não iniciado" | "nao iniciado" => "not_started",
            "finished" | "concluído" | "concluido" => "finished",
            "discontinued" | "descontinuado" => "discontinued",
            other => {
                if let Some(stripped) = other.strip_prefix("/api/v3/project_statuses/") {
                    stripped
                } else {
                    other
                }
            }
        };

        json!({ "href": format!("/api/v3/project_statuses/{status_id}") })
    }

    /// Splits a schema object into custom and standard fields, sorted by key
    fn parse_schema_fields(
        schema_obj: &serde_json::Map<String, serde_json::Value>,
    ) -> (Vec<CustomFieldSchema>, Vec<CustomFieldSchema>) {
        let mut custom_fields = Vec::new();
        let mut standard_fields = Vec::new();

        for (key, def) in schema_obj {
            if key.starts_with('_') {
                continue;
            }
            let Some(def_obj) = def.as_object() else {
                continue;
            };
            let Some(field_type) = def_obj.get("type").and_then(|t| t.as_str()) else {
                continue;
            };

            let entry = CustomFieldSchema {
                key: key.clone(),
                name: def_obj
                    .get("name")
                    .and_then(|n| n.as_str())
                    .unwrap_or(key)
                    .to_string(),
                field_type: field_type.to_string(),
                required: def_obj
                    .get("required")
                    .and_then(|r| r.as_bool())
                    .unwrap_or(false),
                writable: def_obj
                    .get("writable")
                    .and_then(|w| w.as_bool())
                    .unwrap_or(false),
                has_default: def_obj
                    .get("hasDefault")
                    .and_then(|d| d.as_bool())
                    .unwrap_or(false),
                location: def_obj
                    .get("location")
                    .and_then(|l| l.as_str())
                    .unwrap_or("root")
                    .to_string(),
                allowed_values: Self::extract_allowed_values(def_obj),
            };

            if key.starts_with("customField") {
                custom_fields.push(entry);
            } else {
                standard_fields.push(entry);
            }
        }

        custom_fields.sort_by(|a, b| a.key.cmp(&b.key));
        standard_fields.sort_by(|a, b| a.key.cmp(&b.key));

        (custom_fields, standard_fields)
    }

    /// Converts an array of numeric custom-option IDs into HAL link objects
    fn custom_option_id_links(value: &serde_json::Value) -> Option<serde_json::Value> {
        let arr = value.as_array()?;
        if arr.is_empty() {
            return None;
        }
        // Scoped to arrays only: a scalar number could be a genuine int custom field, which needs the schema to disambiguate.
        let ids: Option<Vec<i64>> = arr
            .iter()
            .map(|item| match item {
                serde_json::Value::Number(n) => n.as_i64(),
                serde_json::Value::String(s) => s.parse::<i64>().ok(),
                _ => None,
            })
            .collect();
        let ids = ids?;
        Some(json!(
            ids.iter()
                .map(|id| json!({ "href": format!("/api/v3/custom_options/{id}") }))
                .collect::<Vec<_>>()
        ))
    }

    fn is_hal_link_value(v: &serde_json::Value) -> bool {
        if v.get("href").is_some() {
            return true;
        }
        v.as_array().is_some_and(|arr| {
            !arr.is_empty() && arr.iter().all(|item| item.get("href").is_some())
        })
    }

    /// Inserts a nullable HAL link for a resource ID (> 0 sets href, <= 0 clears with null)
    fn insert_optional_id_link(
        links: &mut serde_json::Map<String, serde_json::Value>,
        link_key: &str,
        resource: &str,
        id: Option<i64>,
    ) {
        if let Some(id) = id {
            let val = if id > 0 {
                json!({ "href": format!("/api/v3/{resource}/{id}") })
            } else {
                json!({ "href": null })
            };
            links.insert(link_key.into(), val);
        }
    }

    async fn resolve_project_custom_fields(
        &self,
        fields: HashMap<String, serde_json::Value>,
    ) -> Result<HashMap<String, serde_json::Value>, OpenProjectError> {
        if Self::needs_schema_resolution(&fields) {
            let schema = self.get_project_schema(false).await?;
            Self::resolve_custom_fields_with_schema(fields, &schema.custom_fields)
        } else {
            Ok(fields)
        }
    }

    /// Returns true if any `customField*` entry requires schema lookup to resolve labels, scalars, nulls, or empty arrays
    fn needs_schema_resolution(fields: &HashMap<String, serde_json::Value>) -> bool {
        fields.iter().any(|(k, v)| {
            k.starts_with("customField")
                && !v.is_boolean()
                && !(v.is_f64() && !v.is_i64() && !v.is_u64())
                && v.get("raw").is_none()
                && !Self::is_hal_link_value(v)
                && Self::custom_option_id_links(v).is_none()
        })
    }

    fn option_href(opt: &CustomOptionSummary) -> Option<String> {
        if !opt.href.is_empty() {
            Some(opt.href.clone())
        } else {
            opt.id.map(|id| format!("/api/v3/custom_options/{id}"))
        }
    }

    fn resolve_custom_option_item(
        field_schema: &CustomFieldSchema,
        item: &serde_json::Value,
    ) -> Result<serde_json::Value, OpenProjectError> {
        if item.get("href").is_some() {
            return Ok(item.clone());
        }

        let numeric_id = match item {
            serde_json::Value::Number(n) => n.as_i64(),
            serde_json::Value::String(s) => s.trim().parse::<i64>().ok(),
            _ => None,
        };

        if let Some(id) = numeric_id {
            if let Some(opt) = field_schema
                .allowed_values
                .iter()
                .find(|opt| opt.id == Some(id))
            {
                if let Some(href) = Self::option_href(opt) {
                    return Ok(json!({ "href": href }));
                }
            } else if field_schema.allowed_values.is_empty() {
                return Ok(json!({ "href": format!("/api/v3/custom_options/{id}") }));
            }
        }

        if let Some(label) = item.as_str() {
            let trimmed = label.trim();
            if let Some(opt) = field_schema
                .allowed_values
                .iter()
                .find(|opt| opt.value == label || opt.value == trimmed)
                .or_else(|| {
                    field_schema
                        .allowed_values
                        .iter()
                        .find(|opt| opt.value.eq_ignore_ascii_case(trimmed))
                })
                && let Some(href) = Self::option_href(opt)
            {
                return Ok(json!({ "href": href }));
            }
        }

        let valid_options: Vec<String> = field_schema
            .allowed_values
            .iter()
            .map(|opt| match opt.id {
                Some(id) => format!("{} (id: {})", opt.value, id),
                None => opt.value.clone(),
            })
            .collect();

        Err(OpenProjectError::Validation(format!(
            "Invalid value {} for custom field '{}' ({}). Valid options: [{}]",
            item,
            field_schema.key,
            field_schema.name,
            valid_options.join(", ")
        )))
    }

    /// Resolves custom_fields (labels, IDs, nulls, empty arrays) using the active schema
    fn resolve_custom_fields_with_schema(
        fields: HashMap<String, serde_json::Value>,
        schema: &[CustomFieldSchema],
    ) -> Result<HashMap<String, serde_json::Value>, OpenProjectError> {
        let schema_map: HashMap<&str, &CustomFieldSchema> =
            schema.iter().map(|s| (s.key.as_str(), s)).collect();

        let mut out = HashMap::new();
        let mut resolved_links = serde_json::Map::new();

        for (k, v) in fields {
            if k == "_links" {
                if let Some(obj) = v.as_object() {
                    for (lk, lv) in obj {
                        resolved_links.insert(lk.clone(), lv.clone());
                    }
                } else {
                    out.insert(k, v);
                }
                continue;
            }

            if !k.starts_with("customField") {
                out.insert(k, v);
                continue;
            }

            let Some(field_schema) = schema_map.get(k.as_str()).copied() else {
                out.insert(k, v);
                continue;
            };

            if field_schema.location != "_links" {
                out.insert(k, v);
                continue;
            }

            match field_schema.field_type.as_str() {
                "[]CustomOption" => {
                    if Self::is_hal_link_value(&v) {
                        resolved_links.insert(k, v);
                    } else if v.is_null() {
                        resolved_links.insert(k, json!([]));
                    } else if let Some(arr) = v.as_array() {
                        let mut resolved = Vec::with_capacity(arr.len());
                        for item in arr {
                            resolved.push(Self::resolve_custom_option_item(field_schema, item)?);
                        }
                        resolved_links.insert(k, serde_json::Value::Array(resolved));
                    } else if v.is_string() || v.is_number() {
                        let item = Self::resolve_custom_option_item(field_schema, &v)?;
                        resolved_links.insert(k, json!([item]));
                    } else {
                        return Err(OpenProjectError::Validation(format!(
                            "Invalid value {} for custom field '{}' ({}): expected array, string, number, or null",
                            v, field_schema.key, field_schema.name
                        )));
                    }
                }
                "CustomOption" => {
                    if Self::is_hal_link_value(&v) {
                        resolved_links.insert(k, v);
                    } else if v.is_null() {
                        resolved_links.insert(k, json!({ "href": null }));
                    } else if v.is_string() || v.is_number() {
                        let resolved = Self::resolve_custom_option_item(field_schema, &v)?;
                        resolved_links.insert(k, resolved);
                    } else {
                        return Err(OpenProjectError::Validation(format!(
                            "Invalid value {} for custom field '{}' ({}): expected string, number, HAL link, or null",
                            v, field_schema.key, field_schema.name
                        )));
                    }
                }
                _ => {
                    if v.is_null() {
                        resolved_links.insert(k, json!({ "href": null }));
                    } else if v.as_array().is_some_and(|arr| arr.is_empty())
                        || Self::is_hal_link_value(&v)
                    {
                        resolved_links.insert(k, v);
                    } else {
                        out.insert(k, v);
                    }
                }
            }
        }

        if !resolved_links.is_empty() {
            out.insert("_links".into(), serde_json::Value::Object(resolved_links));
        }

        Ok(out)
    }

    /// Merges custom_fields into a request body, routing HAL link values into `_links`
    fn apply_custom_fields(
        body: &mut serde_json::Value,
        fields: HashMap<String, serde_json::Value>,
    ) {
        for (k, v) in fields {
            if k == "_links" {
                if let Some(extra_links) = v.as_object() {
                    if body.get("_links").and_then(|l| l.as_object()).is_none() {
                        body["_links"] = json!({});
                    }
                    if let Some(target_links) = body["_links"].as_object_mut() {
                        for (lk, lv) in extra_links {
                            target_links.insert(lk.clone(), lv.clone());
                        }
                    }
                }
            } else {
                let v = if k.starts_with("customField") {
                    Self::custom_option_id_links(&v).unwrap_or(v)
                } else {
                    v
                };

                if Self::is_hal_link_value(&v) {
                    if body.get("_links").and_then(|l| l.as_object()).is_none() {
                        body["_links"] = json!({});
                    }
                    if let Some(target_links) = body["_links"].as_object_mut() {
                        target_links.insert(k, v);
                    }
                } else if let Some(obj) = body.as_object_mut() {
                    obj.insert(k, v);
                }
            }
        }
    }

    /// Extracts allowedValues from `_embedded.allowedValues` or `_links.allowedValues` in a schema field
    fn extract_allowed_values(
        def_obj: &serde_json::Map<String, serde_json::Value>,
    ) -> Vec<CustomOptionSummary> {
        if let Some(embedded_vals) = def_obj
            .get("_embedded")
            .and_then(|e| e.get("allowedValues"))
            .and_then(|a| a.as_array())
        {
            return embedded_vals
                .iter()
                .filter_map(|item| serde_json::from_value::<HalCustomOption>(item.clone()).ok())
                .map(Into::into)
                .collect();
        }

        if let Some(link_vals) = def_obj
            .get("_links")
            .and_then(|l| l.get("allowedValues"))
            .and_then(|a| a.as_array())
        {
            return link_vals
                .iter()
                .filter_map(|item| {
                    let href = item.get("href").and_then(|h| h.as_str())?.to_string();
                    let value = item
                        .get("title")
                        .and_then(|t| t.as_str())
                        .unwrap_or(&href)
                        .to_string();
                    let id = href
                        .trim_end_matches('/')
                        .rsplit('/')
                        .next()?
                        .parse::<i64>()
                        .ok();
                    Some(CustomOptionSummary { id, value, href })
                })
                .collect();
        }

        Vec::new()
    }

    /// Lists all work package priorities available in OpenProject
    pub async fn list_priorities(&self) -> Result<Vec<PrioritySummary>, OpenProjectError> {
        let resp = self.request(Method::GET, "priorities").send().await?;
        let body = Self::handle_response(resp).await?;
        let col: HalCollection<HalPriority> = serde_json::from_str(&body)?;
        Ok(col.embedded.elements.into_iter().map(Into::into).collect())
    }

    /// Adds a comment (activity) to a work package
    pub async fn add_work_package_comment(
        &self,
        work_package_id: i64,
        comment: &str,
        internal: bool,
    ) -> Result<ActivitySummary, OpenProjectError> {
        let mut body = json!({
            "comment": { "raw": comment }
        });
        if internal {
            body["internal"] = json!(true);
        }

        let path = format!("work_packages/{work_package_id}/activities");
        let resp = self
            .request(Method::POST, &path)
            .header(header::CONTENT_TYPE, "application/json")
            .json(&body)
            .send()
            .await?;

        let resp_body = Self::handle_response(resp).await?;
        let activity: HalActivity = serde_json::from_str(&resp_body)?;
        Ok(activity.into())
    }

    /// Lists activities (comments and field change history) for a work package
    pub async fn list_work_package_activities(
        &self,
        work_package_id: i64,
    ) -> Result<Vec<ActivitySummary>, OpenProjectError> {
        let path = format!("work_packages/{work_package_id}/activities");
        let resp = self.request(Method::GET, &path).send().await?;
        let body = Self::handle_response(resp).await?;
        let col: HalCollection<HalActivity> = serde_json::from_str(&body)?;
        Ok(col.embedded.elements.into_iter().map(Into::into).collect())
    }

    /// Lists time entries with optional filters and pagination
    pub async fn list_time_entries(
        &self,
        filter: &TimeEntryFilterBuilder,
        page: usize,
        page_size: usize,
    ) -> Result<PaginatedResponse<TimeEntrySummary>, OpenProjectError> {
        let page = page.max(1);
        let page_size = page_size.clamp(1, 100);

        let mut req = self.request(Method::GET, "time_entries").query(&[
            ("offset", page.to_string()),
            ("pageSize", page_size.to_string()),
        ]);

        if let Some(query_str) = filter.to_query_string() {
            req = req.query(&[("filters", query_str)]);
        }

        let resp = req.send().await?;
        let body = Self::handle_response(resp).await?;
        let col: HalCollection<HalTimeEntry> = serde_json::from_str(&body)?;

        Ok(PaginatedResponse {
            total: col.total,
            page,
            page_size,
            items: col.embedded.elements.into_iter().map(Into::into).collect(),
        })
    }

    /// Lists relations/dependencies for a work package
    pub async fn list_relations(
        &self,
        work_package_id: i64,
    ) -> Result<Vec<RelationSummary>, OpenProjectError> {
        let path = format!("work_packages/{work_package_id}/relations");
        let resp = self.request(Method::GET, &path).send().await?;
        let body = Self::handle_response(resp).await?;
        let col: HalCollection<HalRelation> = serde_json::from_str(&body)?;
        Ok(col.embedded.elements.into_iter().map(Into::into).collect())
    }

    /// Creates a relation/dependency between two work packages
    pub async fn create_relation(
        &self,
        req: CreateRelationRequest,
    ) -> Result<RelationSummary, OpenProjectError> {
        let normalized_type = match req.relation_type.trim().to_lowercase().as_str() {
            "blocked_by" | "blocked by" => "blocked",
            "part_of" | "part of" => "partof",
            other => other,
        }
        .to_string();

        let mut body = json!({
            "_type": "Relation",
            "type": normalized_type,
            "_links": {
                "to": { "href": format!("/api/v3/work_packages/{}", req.to_id) }
            }
        });

        if let Some(desc) = req.description {
            body["description"] = json!(desc);
        }
        if let Some(lag) = req.lag {
            body["lag"] = json!(lag);
        }

        let path = format!("work_packages/{}/relations", req.from_id);
        let resp = self
            .request(Method::POST, &path)
            .header(header::CONTENT_TYPE, "application/json")
            .json(&body)
            .send()
            .await?;

        let resp_body = Self::handle_response(resp).await?;
        let relation: HalRelation = serde_json::from_str(&resp_body)?;
        Ok(relation.into())
    }

    /// Deletes a work package relation by ID
    pub async fn delete_relation(&self, id: i64) -> Result<(), OpenProjectError> {
        let path = format!("relations/{id}");
        let resp = self.request(Method::DELETE, &path).send().await?;
        Self::handle_response(resp).await?;
        Ok(())
    }

    /// Updates an existing time entry by ID (PATCH /api/v3/time_entries/{id})
    pub async fn update_time_entry(
        &self,
        req: UpdateTimeEntryRequest,
    ) -> Result<TimeEntrySummary, OpenProjectError> {
        let mut body = json!({});
        let mut links = serde_json::Map::new();

        if let Some(h) = req.hours {
            let parsed = parse_duration(&h).map_err(OpenProjectError::Validation)?;
            body["hours"] = json!(parsed);
        }
        if let Some(c) = req.comment {
            body["comment"] = json!({ "raw": c });
        }
        if let Some(d) = req.spent_on {
            body["spentOn"] = json!(d);
        }
        if let Some(aid) = req.activity_id {
            links.insert(
                "activity".into(),
                json!({ "href": format!("/api/v3/time_entries/activities/{aid}") }),
            );
        }
        if let Some(wpid) = req.work_package_id {
            links.insert(
                "workPackage".into(),
                json!({ "href": format!("/api/v3/work_packages/{wpid}") }),
            );
        }
        if let Some(uid) = req.user_id {
            links.insert(
                "user".into(),
                json!({ "href": format!("/api/v3/users/{uid}") }),
            );
        }
        if !links.is_empty() {
            body["_links"] = serde_json::Value::Object(links);
        }

        let path = format!("time_entries/{}", req.id);
        let resp = self
            .request(Method::PATCH, &path)
            .header(header::CONTENT_TYPE, "application/json")
            .json(&body)
            .send()
            .await?;
        let resp_body = Self::handle_response(resp).await?;
        let te: HalTimeEntry = serde_json::from_str(&resp_body)?;
        Ok(te.into())
    }

    /// Deletes a time entry by ID (DELETE /api/v3/time_entries/{id})
    pub async fn delete_time_entry(&self, id: i64) -> Result<(), OpenProjectError> {
        let path = format!("time_entries/{id}");
        let resp = self.request(Method::DELETE, &path).send().await?;
        Self::handle_response(resp).await?;
        Ok(())
    }

    /// Deletes a work package by ID (DELETE /api/v3/work_packages/{id})
    pub async fn delete_work_package(&self, id: i64) -> Result<(), OpenProjectError> {
        let path = format!("work_packages/{id}");
        let resp = self.request(Method::DELETE, &path).send().await?;
        Self::handle_response(resp).await?;
        Ok(())
    }
}
