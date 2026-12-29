import type { AgentRoleKey } from "@/shared/utils/agentRoles";

export interface AgentRoleTemplate {
  id: string;
  category: "productContent" | "engineeringDesign";
  roleKey: AgentRoleKey;
  avatarEmoji: string;
  avatarColor: string;
  nameKey: string;
  tagKey: string;
  specialtyKey: string;
  promptKey: string;
}

/**
 * Built-in role identity templates for `03-G · 从身份模板创建智能体`.
 * Instantiates real persisted `Agent` records via `ipc.createAgent`.
 */
export const AGENT_ROLE_TEMPLATES: readonly AgentRoleTemplate[] = [
  {
    id: "tpl_product_planner",
    category: "productContent",
    roleKey: "planning",
    avatarEmoji: "策",
    avatarColor: "#7c3aed",
    nameKey: "contacts:team.templates.productPlanner.name",
    tagKey: "contacts:team.templates.productPlanner.tag",
    specialtyKey: "contacts:team.templates.productPlanner.specialty",
    promptKey: "contacts:team.templates.productPlanner.prompt",
  },
  {
    id: "tpl_data_analyst",
    category: "productContent",
    roleKey: "research",
    avatarEmoji: "数",
    avatarColor: "#0284c7",
    nameKey: "contacts:team.templates.dataAnalyst.name",
    tagKey: "contacts:team.templates.dataAnalyst.tag",
    specialtyKey: "contacts:team.templates.dataAnalyst.specialty",
    promptKey: "contacts:team.templates.dataAnalyst.prompt",
  },
  {
    id: "tpl_creative_editor",
    category: "productContent",
    roleKey: "creative",
    avatarEmoji: "创",
    avatarColor: "#db2777",
    nameKey: "contacts:team.templates.creativeEditor.name",
    tagKey: "contacts:team.templates.creativeEditor.tag",
    specialtyKey: "contacts:team.templates.creativeEditor.specialty",
    promptKey: "contacts:team.templates.creativeEditor.prompt",
  },
  {
    id: "tpl_frontend_dev",
    category: "engineeringDesign",
    roleKey: "execution",
    avatarEmoji: "前",
    avatarColor: "#2563eb",
    nameKey: "contacts:team.templates.frontendDev.name",
    tagKey: "contacts:team.templates.frontendDev.tag",
    specialtyKey: "contacts:team.templates.frontendDev.specialty",
    promptKey: "contacts:team.templates.frontendDev.prompt",
  },
  {
    id: "tpl_architect",
    category: "engineeringDesign",
    roleKey: "planning",
    avatarEmoji: "架",
    avatarColor: "#0f766e",
    nameKey: "contacts:team.templates.architect.name",
    tagKey: "contacts:team.templates.architect.tag",
    specialtyKey: "contacts:team.templates.architect.specialty",
    promptKey: "contacts:team.templates.architect.prompt",
  },
  {
    id: "tpl_qa_reviewer",
    category: "engineeringDesign",
    roleKey: "review",
    avatarEmoji: "测",
    avatarColor: "#15803d",
    nameKey: "contacts:team.templates.qaReviewer.name",
    tagKey: "contacts:team.templates.qaReviewer.tag",
    specialtyKey: "contacts:team.templates.qaReviewer.specialty",
    promptKey: "contacts:team.templates.qaReviewer.prompt",
  },
] as const;
