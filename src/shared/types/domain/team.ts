export type TeamSubView =
  | "squads"
  | "allAgents"
  | "memberAllAgents"
  | "memberSquads"
  | "humanTeams"
  | "cli"
  | "notifications";

export interface AgentSquad {
  id: string;
  name: string;
  description: string;
  avatarText: string;
  avatarColor: string;
  avatarUrl?: string;
  memberAgentIds: string[];
  workspaceIds: string[];
  createdAt: number;
  updatedAt: number;
}

export interface AgentShareConfig {
  agentId: string;
  allowClone: boolean;
  allowFull: boolean;
  allowedWorkspaceIds: string[];
}

export type BorrowMode = "clone" | "full";
export type BorrowDuration = "task_only" | "7d" | "30d" | "permanent";

export interface BorrowedAgentLease {
  id: string;
  agentId: string;
  sourceMemberId: string;
  sourceMemberName: string;
  sourceTeamName: string;
  mode: BorrowMode;
  workspaceId: string;
  duration: BorrowDuration;
  priorityLock: boolean;
  roleKey: string;
  createdAt: number;
}

export type HumanTeamRelation = "created" | "joined";
export type CloudTeamRole = "owner" | "admin" | "member";

export interface HumanTeam {
  id: string;
  name: string;
  description: string;
  workspaceIds: string[];
  relation?: HumanTeamRelation;
  myRole?: CloudTeamRole;
  ownerUserId?: string;
  inviteCode?: string;
  ownerName?: string;
  memberCount?: number;
  createdAt: number;
  updatedAt?: number;
}

export interface HumanSharedAgentOffer {
  id: string;
  name: string;
  roleKey: string;
  description: string;
  avatarEmoji: string;
  avatarColor: string;
  allowClone: boolean;
  allowFull: boolean;
  remoteNodeId?: string;
}

export interface HumanMember {
  id: string;
  userId?: string;
  teamId: string;
  email?: string;
  name: string;
  roleTitle: string;
  teamRole?: CloudTeamRole;
  avatarText: string;
  avatarUrl?: string;
  isSelf?: boolean;
  online: boolean;
  sharedAgents: HumanSharedAgentOffer[];
  createdAt: number;
}

export type ExternalChannelKind =
  | "feishu"
  | "dingtalk"
  | "wecom"
  | "slack"
  | "imap"
  | "teams"
  | "webhook";

export type ExternalIngestScope =
  | "mentions_and_todos"
  | "assigned_only"
  | "all_changes"
  | "muted";

export interface ExternalNotifGroup {
  id: string;
  name: string;
  memberCount: number;
  kindLabel: string;
  defaultWorkspaceId: string;
  ingestScope: ExternalIngestScope;
  requireHumanPushback: boolean;
  enabled: boolean;
  lastSyncedAt: number | null;
}

export interface ExternalNotifChannel {
  id: string;
  kind: ExternalChannelKind;
  name: string;
  status: "connected" | "needs_reconnect";
  accountHint: string;
  groups: ExternalNotifGroup[];
  createdAt: number;
}
