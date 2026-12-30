export interface Workspace {
  id: string;
  space_id?: string;
  name: string;
  cwd: string;
  description: string;
  parent_id: string;
  setup_cmd?: string;
  verify_cmd?: string;
  is_default: boolean;
  sort_order: number;
  created_at: number;
  updated_at: number;
}

export type ProjectDocCategory = "design" | "contract" | "decision" | "experience" | "note";
export type DocContextWeight = "core" | "on_demand" | "excluded";
export type ProjectDocNodeType = "doc" | "folder";
export type ProjectDocStatus = "draft" | "published";

export interface ProjectDoc {
  id: number;
  root_workspace_id: string;
  parent_id: number | null;
  node_type: ProjectDocNodeType | string;
  sort_order: number;
  title: string;
  category: ProjectDocCategory | string;
  context_weight?: DocContextWeight | string;
  summary: string;
  content: string;
  source_workspace_id: string;
  source_workspace_name: string;
  source_room_id: string;
  source_room_name: string;
  source_msg_id: number | null;
  author_name: string;
  version: number;
  status: ProjectDocStatus | string;
  has_draft: boolean;
  draft_parent_id: number | null;
  draft_parent_set: boolean;
  draft_title: string;
  draft_category: ProjectDocCategory | string;
  draft_summary: string;
  draft_content: string;
  draft_updated_at: number;
  created_at: number;
  updated_at: number;
}

export type ProjectDocProposalStatus = "pending" | "accepted" | "rejected";

export interface ProjectDocProposal {
  id: number;
  doc_id: number;
  root_workspace_id: string;
  base_version: number;
  author_agent_id: string;
  author_name: string;
  source_room_id: string;
  source_work_order_id: string;
  reason: string;
  proposed_title: string;
  proposed_summary: string;
  proposed_content: string;
  status: ProjectDocProposalStatus | string;
  created_at: number;
  resolved_at: number;
}

export interface AcceptProjectDocProposalResult {
  doc: ProjectDoc;
  proposal: ProjectDocProposal;
}

export type RoomDocRelation = "derived" | "review" | "reference" | "";

export interface RoomDoc {
  id: number;
  room_id: string;
  title: string;
  category: ProjectDocCategory | string;
  summary: string;
  content: string;
  author_agent_id: string;
  author_name: string;
  source_msg_id: number | null;
  parent_doc_id: number | null;
  relation: RoomDocRelation | string;
  version: number;
  promoted_project_doc_id: number | null;
  promoted_version: number;
  created_at: number;
  updated_at: number;
}

export interface PromoteRoomDocResult {
  room_doc: RoomDoc;
  project_doc: ProjectDoc;
}

export interface DocRevisionSummary {
  doc_id: number;
  version: number;
  title: string;
  category: string;
  summary: string;
  author_name: string;
  created_at: number;
  char_count: number;
}

export interface DocDiffMetaChange {
  field: "title" | "category" | "summary" | string;
  old_value: string;
  new_value: string;
}

export interface DocDiffLine {
  kind: "context" | "add" | "del" | string;
  old_line: number | null;
  new_line: number | null;
  text: string;
}

export interface DocDiffHunk {
  old_start: number;
  old_count: number;
  new_start: number;
  new_count: number;
  heading: string | null;
  lines: DocDiffLine[];
}

export interface DocStructuredDiff {
  doc_id: number;
  from_version: number;
  to_version: number;
  from_author: string;
  to_author: string;
  from_created_at: number;
  to_created_at: number;
  meta_changes: DocDiffMetaChange[];
  status: "unchanged" | "diff" | "too_large" | string;
  added_lines: number;
  removed_lines: number;
  hunks: DocDiffHunk[];
  fallback_old_content: string | null;
  fallback_new_content: string | null;
}

export interface RoomDocDockTarget {
  roomId: string;
  docId: number;
}

export interface MessageRoomDocRef {
  id: number;
  title: string;
  category?: string;
  summary?: string;
  version: number;
  action?: "created" | "updated" | string;
}

export interface LocalDirEntry {
  name: string;
  path: string;
  is_dir: boolean;
  size_bytes: number;
}

export interface LocalFilePreview {
  kind: "external_url" | "markdown" | "code" | "text" | "image" | "directory" | "binary" | string;
  resolved_path: string;
  parent_dir: string;
  file_name: string;
  extension: string;
  size_bytes: number;
  truncated: boolean;
  text_content: string;
  line_start: number | null;
  line_end: number | null;
  entries: LocalDirEntry[];
  image_data_url?: string;
}

export interface LocalFileDockTarget {
  href: string;
  baseCwd: string;
  nonce: number;
}
