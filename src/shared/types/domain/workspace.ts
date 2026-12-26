export interface Workspace {
  id: string;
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
