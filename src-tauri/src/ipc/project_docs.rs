use tauri::State;

use crate::application::AppServices;
use crate::domain::doc_diff::{DocRevisionSummary, DocStructuredDiff};
use crate::domain::project_doc::{
    AcceptProjectDocProposalResult, CreateProjectDocInput, ProjectDoc, ProjectDocProposal,
    UpdateProjectDocInput,
};
use crate::ipc::run_blocking;
use crate::shared::error::AppResult;

#[tauri::command]
pub async fn cmd_list_project_docs(
    services: State<'_, AppServices>,
    workspace_id: Option<String>,
) -> AppResult<Vec<ProjectDoc>> {
    let svc = services.project_docs.clone();
    run_blocking(move || match workspace_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(wid) => svc.list_by_workspace(wid),
        None => svc.list_all(),
    })
    .await
}

#[tauri::command]
pub async fn cmd_create_project_doc(
    services: State<'_, AppServices>,
    input: CreateProjectDocInput,
) -> AppResult<ProjectDoc> {
    let svc = services.project_docs.clone();
    run_blocking(move || svc.create(&input)).await
}

#[tauri::command]
pub async fn cmd_create_project_doc_draft(
    services: State<'_, AppServices>,
    input: CreateProjectDocInput,
) -> AppResult<ProjectDoc> {
    let svc = services.project_docs.clone();
    run_blocking(move || svc.create_draft(&input)).await
}

#[tauri::command]
pub async fn cmd_update_project_doc(
    services: State<'_, AppServices>,
    doc_id: i64,
    patch: UpdateProjectDocInput,
) -> AppResult<ProjectDoc> {
    let svc = services.project_docs.clone();
    run_blocking(move || svc.update(doc_id, &patch)).await
}

#[tauri::command]
pub async fn cmd_save_project_doc_draft(
    services: State<'_, AppServices>,
    doc_id: i64,
    patch: UpdateProjectDocInput,
) -> AppResult<ProjectDoc> {
    let svc = services.project_docs.clone();
    run_blocking(move || svc.save_draft(doc_id, &patch)).await
}

#[tauri::command]
pub async fn cmd_publish_project_doc(
    services: State<'_, AppServices>,
    doc_id: i64,
    patch: UpdateProjectDocInput,
) -> AppResult<ProjectDoc> {
    let svc = services.project_docs.clone();
    run_blocking(move || svc.publish(doc_id, &patch)).await
}

#[tauri::command]
pub async fn cmd_discard_project_doc_draft(
    services: State<'_, AppServices>,
    doc_id: i64,
) -> AppResult<Option<ProjectDoc>> {
    let svc = services.project_docs.clone();
    run_blocking(move || svc.discard_draft(doc_id)).await
}

#[tauri::command]
pub async fn cmd_delete_project_doc(
    services: State<'_, AppServices>,
    doc_id: i64,
) -> AppResult<bool> {
    let svc = services.project_docs.clone();
    run_blocking(move || svc.delete(doc_id)).await
}

#[tauri::command]
pub async fn cmd_list_project_doc_revisions(
    services: State<'_, AppServices>,
    doc_id: i64,
) -> AppResult<Vec<DocRevisionSummary>> {
    let svc = services.project_docs.clone();
    run_blocking(move || svc.list_revisions(doc_id)).await
}

#[tauri::command]
pub async fn cmd_diff_project_doc_revisions(
    services: State<'_, AppServices>,
    doc_id: i64,
    from_version: i64,
    to_version: i64,
) -> AppResult<DocStructuredDiff> {
    let svc = services.project_docs.clone();
    run_blocking(move || svc.diff_revisions(doc_id, from_version, to_version)).await
}

#[tauri::command]
pub async fn cmd_list_project_doc_proposals(
    services: State<'_, AppServices>,
    doc_id: Option<i64>,
    status: Option<String>,
) -> AppResult<Vec<ProjectDocProposal>> {
    let svc = services.project_docs.clone();
    run_blocking(move || svc.list_proposals(doc_id, status.as_deref())).await
}

#[tauri::command]
pub async fn cmd_diff_project_doc_proposal(
    services: State<'_, AppServices>,
    proposal_id: i64,
) -> AppResult<DocStructuredDiff> {
    let svc = services.project_docs.clone();
    run_blocking(move || svc.diff_proposal(proposal_id)).await
}

#[tauri::command]
pub async fn cmd_accept_project_doc_proposal(
    services: State<'_, AppServices>,
    proposal_id: i64,
) -> AppResult<AcceptProjectDocProposalResult> {
    let svc = services.project_docs.clone();
    run_blocking(move || svc.accept_proposal(proposal_id)).await
}

#[tauri::command]
pub async fn cmd_reject_project_doc_proposal(
    services: State<'_, AppServices>,
    proposal_id: i64,
) -> AppResult<ProjectDocProposal> {
    let svc = services.project_docs.clone();
    run_blocking(move || svc.reject_proposal(proposal_id)).await
}
