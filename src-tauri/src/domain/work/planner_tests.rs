use super::*;

fn sample_roster() -> WorkRosterSnapshot {
    WorkRosterSnapshot {
        workspace_id: "ws_erp".to_string(),
        workspace_path: "/tmp/erp".to_string(),
        scope: "squad".to_string(),
        workspace_top_dirs: vec![
            "services".to_string(),
            "frontend".to_string(),
            "docs".to_string(),
        ],
        members: vec![
            RosterMemberEntry {
                agent_id: "ag_1".to_string(),
                name: "Dev-A".to_string(),
                role_key: "execution".to_string(),
                specialty: "Specializes in IAM, RBAC, and authentication services".to_string(),
                skills: vec!["rust".to_string(), "oauth".to_string()],
                node_id: String::new(),
                recent_subdirs: vec!["services/iam".to_string()],
            },
            RosterMemberEntry {
                agent_id: "ag_2".to_string(),
                name: "Dev-B".to_string(),
                role_key: "execution".to_string(),
                specialty: "Specializes in order lifecycle, pricing, and checkout pipelines"
                    .to_string(),
                skills: vec!["rust".to_string(), "sql".to_string()],
                node_id: "node_peer_1".to_string(),
                recent_subdirs: vec!["services/order".to_string()],
            },
        ],
    }
}

#[test]
fn prompt_embeds_full_roster_subdirs_and_tagged_assignment_contract() {
    let roster = sample_roster();
    let (sys, usr) = build_roster_aware_plan_prompts(
        "ERP upgrade",
        "Update IAM RBAC and order checkout",
        &roster,
        &[],
        PromptLocale::ZhCn,
    );
    assert!(sys.contains("\"kind\":\"existing\""));
    assert!(sys.contains("\"kind\":\"spawn\""));
    assert!(sys.contains("template_id"));
    assert!(usr.contains("tpl_backend_dev"));
    assert!(usr.contains("tpl_frontend_dev"));
    assert!(usr.contains("Specializes in IAM, RBAC, and authentication services"));
    assert!(usr.contains("services/iam"));
    assert!(usr.contains("services/order"));
    assert!(usr.contains("frontend"));
    assert!(usr.contains("\"assignment\""));
}

#[test]
fn validates_roster_bound_units_plus_dynamic_spawn_and_dependencies() {
    let roster = sample_roster();
    let raw = r#"
    ```json
    {
      "goal_summary": "Build ERP IAM, order flow, and product catalog",
      "complexity": "multi",
      "units": [
        {
          "title": "Implement RBAC permissions",
          "brief": "Add role-based permission checks",
          "target_subdir": "/services/iam/",
          "role_key": "execution",
          "match_reason": "Dev-A owns services/iam and specializes in IAM",
          "assignment": { "kind": "existing", "agent_id": "ag_1" },
          "depends_on_indices": []
        },
        {
          "title": "Implement order checkout",
          "brief": "Wire checkout service with permission check",
          "target_subdir": "services\\order",
          "role_key": "execution",
          "match_reason": "Dev-B owns services/order",
          "assignment": { "kind": "existing", "agent_id": "ag_2" },
          "depends_on_indices": [0]
        },
        {
          "title": "Implement SKU catalog service",
          "brief": "Create product SKU CRUD endpoints",
          "target_subdir": "services/catalog",
          "role_key": "execution",
          "match_reason": "No existing member owns product/SKU catalog",
          "assignment": {
            "kind": "spawn",
            "name": "Catalog Specialist",
            "role_key": "execution",
            "template_id": "tpl_backend_dev",
            "specialty": "Owns product catalog and SKU inventory domain",
            "extra_prompt": "Ensure strict idempotency on inventory writes",
            "skills": ["sql"]
          },
          "depends_on_indices": [0]
        }
      ]
    }
    ```
    "#;

    let res = parse_and_validate_plan(raw, &roster).expect("plan should validate");
    assert!(res.warnings.is_empty());
    assert_eq!(res.draft.complexity, "multi");
    assert_eq!(res.draft.units.len(), 3);
    assert_eq!(res.draft.units[0].assignee_id, "ag_1");
    assert_eq!(res.draft.units[0].target_subdir, "services/iam");
    assert_eq!(res.draft.units[1].assignee_id, "ag_2");
    assert_eq!(res.draft.units[1].target_subdir, "services/order");
    assert_eq!(res.draft.units[1].depends_on_indices, vec![0]);
    assert_eq!(res.draft.units[2].assignee_id, "");
    let sp = res.draft.units[2].spawn_spec.as_ref().unwrap();
    assert_eq!(sp.name, "Catalog Specialist");
    assert_eq!(sp.template_id, "tpl_backend_dev");
    assert_eq!(sp.extra_prompt, "Ensure strict idempotency on inventory writes");
}

#[test]
fn clears_unknown_spawn_template_id_with_warning() {
    let roster = sample_roster();
    let payload = json!({
        "goal_summary": "Build widget",
        "complexity": "single",
        "units": [{
            "title": "Build widget",
            "brief": "Build widget UI",
            "target_subdir": "frontend",
            "role_key": "execution",
            "match_reason": "No frontend engineer on roster",
            "assignment": {
                "kind": "spawn",
                "name": "Widget Dev",
                "role_key": "execution",
                "template_id": "tpl_does_not_exist",
                "specialty": "React widget components",
                "extra_prompt": "Keep state pure",
                "skills": []
            },
            "depends_on_indices": []
        }]
    });
    let res = validate_and_normalize_plan_value(&payload, &roster).unwrap();
    let sp = res.draft.units[0].spawn_spec.as_ref().unwrap();
    assert_eq!(sp.template_id, "");
    assert_eq!(sp.extra_prompt, "Keep state pure");
    assert!(res.warnings.iter().any(|w| w.contains("tpl_does_not_exist")));
}

#[test]
fn rejects_hallucinated_assignee_and_enforces_path_and_spawn_cap() {
    let roster = sample_roster();

    // 1. Hallucinated assignee fails closed.
    let bad_id = json!({
        "goal_summary": "Fix bug",
        "complexity": "single",
        "units": [{
            "title": "Fix auth",
            "brief": "Fix token expiry",
            "target_subdir": "services/iam",
            "role_key": "execution",
            "match_reason": "Guess",
            "assignment": { "kind": "existing", "agent_id": "ag_nonexistent" },
            "depends_on_indices": []
        }]
    });
    assert!(validate_and_normalize_plan_value(&bad_id, &roster).is_err());

    // 2. Exact unique name normalizes to ID, unsafe path & bad deps are sanitized.
    let sanitized = json!({
        "goal_summary": "Fix auth",
        "complexity": "multi",
        "units": [{
            "title": "Fix auth",
            "brief": "Fix token expiry",
            "target_subdir": "../escape",
            "role_key": "execution",
            "match_reason": "Dev-A owns IAM",
            "assignment": { "kind": "existing", "agent_id": "Dev-A" },
            "depends_on_indices": [0, 99]
        }]
    });
    let normalized = validate_and_normalize_plan_value(&sanitized, &roster).unwrap();
    assert_eq!(normalized.draft.complexity, "single");
    assert_eq!(normalized.draft.units[0].assignee_id, "ag_1");
    assert!(normalized.draft.units[0].spawn_spec.is_none());
    assert_eq!(normalized.draft.units[0].target_subdir, "");
    assert!(normalized.draft.units[0].depends_on_indices.is_empty());
    assert!(normalized.warnings.len() >= 3);

    // 3. Exceeding MAX_DYNAMIC_SPAWNS_PER_ORDER (3) fails closed.
    let too_many_spawns = json!({
        "goal_summary": "Four spawns",
        "complexity": "multi",
        "units": (0..4).map(|i| json!({
            "title": format!("Domain {i}"),
            "brief": "Build module",
            "target_subdir": "",
            "role_key": "execution",
            "match_reason": "Missing domain",
            "assignment": {
                "kind": "spawn",
                "name": format!("Spec {i}"),
                "role_key": "execution",
                "specialty": format!("Owns domain {i}"),
                "skills": []
            },
            "depends_on_indices": []
        })).collect::<Vec<_>>()
    });
    assert!(validate_and_normalize_plan_value(&too_many_spawns, &roster).is_err());
}

#[test]
fn rejects_dependency_cycles() {
    let roster = sample_roster();
    let cyclic = json!({
        "goal_summary": "Cycle test",
        "complexity": "multi",
        "units": [
            {
                "title": "A",
                "brief": "Do A",
                "target_subdir": "",
                "role_key": "execution",
                "match_reason": "Dev-A",
                "assignment": { "kind": "existing", "agent_id": "ag_1" },
                "depends_on_indices": [1]
            },
            {
                "title": "B",
                "brief": "Do B",
                "target_subdir": "",
                "role_key": "execution",
                "match_reason": "Dev-B",
                "assignment": { "kind": "existing", "agent_id": "ag_2" },
                "depends_on_indices": [0]
            }
        ]
    });
    assert!(validate_and_normalize_plan_value(&cyclic, &roster).is_err());
}

#[test]
fn coalesces_redundant_same_assignee_same_scope_units_and_remaps_deps() {
    let roster = sample_roster();
    let over_split = json!({
        "goal_summary": "Fix IAM bug and wire order",
        "complexity": "multi",
        "units": [
            {
                "title": "Fix token expiry",
                "brief": "Update token TTL",
                "target_subdir": "services/iam",
                "role_key": "execution",
                "match_reason": "Dev-A owns services/iam",
                "assignment": { "kind": "existing", "agent_id": "ag_1" },
                "depends_on_indices": []
            },
            {
                "title": "Add token unit test",
                "brief": "Add TTL regression test",
                "target_subdir": "services/iam",
                "role_key": "execution",
                "match_reason": "Dev-A owns services/iam",
                "assignment": { "kind": "existing", "agent_id": "ag_1" },
                "depends_on_indices": [0]
            },
            {
                "title": "Use new token check in order",
                "brief": "Call updated IAM verifier",
                "target_subdir": "services/order",
                "role_key": "execution",
                "match_reason": "Dev-B owns services/order",
                "assignment": { "kind": "existing", "agent_id": "ag_2" },
                "depends_on_indices": [1]
            }
        ]
    });
    let res = validate_and_normalize_plan_value(&over_split, &roster).unwrap();
    assert_eq!(res.draft.units.len(), 2);
    assert_eq!(res.draft.units[0].assignee_id, "ag_1");
    assert!(res.draft.units[0].brief.contains("Add TTL regression test"));
    assert_eq!(res.draft.units[1].assignee_id, "ag_2");
    assert_eq!(res.draft.units[1].depends_on_indices, vec![0]);
    assert!(!res.warnings.is_empty());
}

#[test]
fn planner_prompt_injects_core_and_cited_docs_while_skipping_excluded() {
    use crate::domain::project_doc::ProjectDoc;

    let mk_doc = |id: i64, title: &str, weight: &str, content: &str| ProjectDoc {
        id,
        root_workspace_id: "ws_1".to_string(),
        parent_id: None,
        node_type: "doc".to_string(),
        sort_order: id,
        title: title.to_string(),
        category: "decision".to_string(),
        context_weight: weight.to_string(),
        summary: String::new(),
        content: content.to_string(),
        source_workspace_id: String::new(),
        source_workspace_name: String::new(),
        source_room_id: String::new(),
        source_room_name: String::new(),
        source_msg_id: None,
        author_name: "me".to_string(),
        version: 2,
        status: "published".to_string(),
        has_draft: false,
        draft_parent_id: None,
        draft_parent_set: false,
        draft_title: String::new(),
        draft_category: String::new(),
        draft_summary: String::new(),
        draft_content: String::new(),
        draft_updated_at: 0.0,
        created_at: 0.0,
        updated_at: 0.0,
    };

    let roster = sample_roster();
    let docs = vec![
        mk_doc(1, "多租户架构底线", "core", "所有表必须包含 tenant_id 隔离"),
        mk_doc(2, "订单接口契约", "on_demand", "POST /v2/orders 需带幂等键"),
        mk_doc(3, "敏感个人备注", "excluded", "绝不暴露给模型的私有内容"),
    ];
    let (_sys, usr) = build_roster_aware_plan_prompts(
        "升级订单结算",
        "支持多租户订单结算",
        &roster,
        &docs,
        PromptLocale::ZhCn,
    );
    assert!(usr.contains("核心上下文"));
    assert!(usr.contains("多租户架构底线"));
    assert!(usr.contains("tenant_id"));
    assert!(usr.contains("引用文档"));
    assert!(usr.contains("订单接口契约"));
    assert!(!usr.contains("敏感个人备注"));
    assert!(!usr.contains("绝不暴露给模型的私有内容"));
}
