import type { Editor } from "@tiptap/core";
import type { Node as PMNode } from "@tiptap/pm/model";
import { NodeSelection, TextSelection } from "@tiptap/pm/state";
import { editorJsonToMarkdown } from "./markdownCodec";
import type { EditorBlockPlugin, MarkdownNodeSerializer } from "./types";

export interface ResolvedBlockTarget {
  /** Exact ProseMirror position of the target block (listItem/taskItem or top-level block). */
  pos: number;
  node: PMNode;
  /** Top-level child position inside `doc` (used for inserting blocks cleanly below). */
  topLevelPos: number;
  topLevelNode: PMNode;
  /** Parent container position (0 for doc, or list pos for listItem) for sibling drag-reorder. */
  parentPos: number;
  isListItem: boolean;
  listItemType: "listItem" | "taskItem" | null;
  /** Bounding rect relative to `containerRef` for handle & highlight positioning. */
  rect: { top: number; left: number; width: number; height: number };
  /** Anchor Y for the 6-dot handle button (aligned to first line). */
  handleTop: number;
  handleLeft: number;
}

export interface DropTargetState {
  insertBeforePos: number;
  lineTop: number;
  lineLeft: number;
  lineWidth: number;
}

export type BlockTurnIntoKind =
  | "paragraph"
  | "h1"
  | "h2"
  | "h3"
  | "h4"
  | "bulletList"
  | "orderedList"
  | "taskList"
  | "codeBlock"
  | "callout"
  | "blockquote";

export function findHoverBlockElement(
  rawTarget: HTMLElement | null,
  pmRoot: HTMLElement
): HTMLElement | null {
  let el: HTMLElement | null = rawTarget;
  while (el && el !== pmRoot) {
    if (el.tagName === "LI" && pmRoot.contains(el)) {
      return el;
    }
    if (el.parentElement === pmRoot) {
      // If hovering a list wrapper directly, pick the first LI only if pointer isn't on a child.
      if (el.tagName === "UL" || el.tagName === "OL") {
        return null;
      }
      return el;
    }
    el = el.parentElement;
  }
  return null;
}

export function resolveBlockFromDom(
  editor: Editor,
  domEl: HTMLElement,
  container: HTMLElement,
  pmRoot: HTMLElement
): ResolvedBlockTarget | null {
  let rawPos: number;
  try {
    rawPos = editor.view.posAtDOM(domEl, 0);
  } catch {
    return null;
  }

  const { doc } = editor.state;
  const clamped = Math.max(0, Math.min(rawPos, doc.content.size));
  const $pos = doc.resolve(clamped);

  let pos: number;
  let node: PMNode | null = null;
  let topLevelPos: number;
  let topLevelNode: PMNode | null = null;
  let parentPos = 0;
  let isListItem = false;
  let listItemType: "listItem" | "taskItem" | null = null;

  if (domEl.tagName === "LI") {
    for (let d = $pos.depth; d >= 1; d--) {
      const n = $pos.node(d);
      if (n.type.name === "listItem" || n.type.name === "taskItem") {
        pos = $pos.before(d);
        node = n;
        listItemType = n.type.name;
        isListItem = true;
        parentPos = d > 1 ? $pos.before(d - 1) : 0;
        break;
      }
    }
    topLevelPos = $pos.depth >= 1 ? $pos.before(1) : 0;
    topLevelNode = $pos.depth >= 1 ? $pos.node(1) : doc.childCount > 0 ? doc.child(0) : null;
  } else if ($pos.depth >= 1) {
    const after = $pos.nodeAfter;
    if (after && after.isAtom && after.isBlock && $pos.depth === 0) {
      pos = clamped;
      node = after;
      topLevelPos = clamped;
      topLevelNode = after;
    } else {
      topLevelPos = $pos.before(1);
      topLevelNode = $pos.node(1);
      pos = topLevelPos;
      node = topLevelNode;
    }
  } else {
    const after = $pos.nodeAfter;
    if (!after) return null;
    pos = clamped;
    node = after;
    topLevelPos = clamped;
    topLevelNode = after;
  }

  if (!node! || !topLevelNode) return null;

  const containerRect = container.getBoundingClientRect();
  const pmRect = pmRoot.getBoundingClientRect();
  const elRect = domEl.getBoundingClientRect();

  const tag = domEl.tagName;
  const lineOffset =
    tag === "H1" ? 5 : tag === "H2" ? 4 : tag === "H3" ? 2 : tag === "HR" ? -8 : 3;

  const relTop = elRect.top - containerRect.top;
  const relLeft = elRect.left - containerRect.left;
  const pmLeft = pmRect.left - containerRect.left;
  const handleLeft = Math.max(4, (isListItem ? Math.min(relLeft, pmLeft) : pmLeft) - 30);

  return {
    pos: pos!,
    node: node!,
    topLevelPos,
    topLevelNode,
    parentPos,
    isListItem,
    listItemType,
    rect: {
      top: relTop,
      left: Math.min(relLeft, pmLeft) - 4,
      width: Math.max(elRect.width, pmRect.width) + 8,
      height: Math.max(elRect.height, 24),
    },
    handleTop: relTop + lineOffset,
    handleLeft,
  };
}

export function computeBlockDropTarget(
  editor: Editor,
  container: HTMLElement,
  targetSnapshot: ResolvedBlockTarget,
  clientY: number
): DropTargetState | null {
  const pmRoot = container.querySelector<HTMLElement>(".pdoc-prosemirror");
  if (!pmRoot) return null;
  const containerRect = container.getBoundingClientRect();
  const pmRect = pmRoot.getBoundingClientRect();

  const { doc } = editor.state;
  const parentNode = targetSnapshot.parentPos === 0 ? doc : doc.nodeAt(targetSnapshot.parentPos);
  if (!parentNode) return null;

  const baseOffset = targetSnapshot.parentPos === 0 ? 0 : targetSnapshot.parentPos + 1;
  let offset = baseOffset;
  const candidates: Array<{ pos: number; size: number; top: number; bottom: number }> = [];

  for (let i = 0; i < parentNode.childCount; i++) {
    const child = parentNode.child(i);
    const dom = editor.view.nodeDOM(offset);
    if (dom instanceof HTMLElement) {
      const r = dom.getBoundingClientRect();
      candidates.push({ pos: offset, size: child.nodeSize, top: r.top, bottom: r.bottom });
    }
    offset += child.nodeSize;
  }

  if (candidates.length === 0) return null;

  let chosenPos = candidates[candidates.length - 1].pos + candidates[candidates.length - 1].size;
  let chosenY = candidates[candidates.length - 1].bottom;

  for (const c of candidates) {
    const mid = (c.top + c.bottom) / 2;
    if (clientY < mid) {
      chosenPos = c.pos;
      chosenY = c.top;
      break;
    }
  }

  return {
    insertBeforePos: chosenPos,
    lineTop: chosenY - containerRect.top,
    lineLeft: pmRect.left - containerRect.left,
    lineWidth: pmRect.width,
  };
}

export function focusResolvedBlock(editor: Editor, target: ResolvedBlockTarget): boolean {
  const { state } = editor;
  const maxPos = state.doc.content.size;
  if (target.pos > maxPos) return false;

  if (target.node.isAtom) {
    const tr = state.tr.setSelection(NodeSelection.create(state.doc, target.pos));
    editor.view.dispatch(tr);
    editor.view.focus();
    return true;
  }

  const start = Math.min(maxPos, target.pos + 1);
  const end = Math.max(start, Math.min(maxPos, target.pos + target.node.nodeSize - 1));
  const fromSel = TextSelection.near(state.doc.resolve(start), 1);
  if (target.node.type.name === "callout" || target.node.type.name === "blockquote") {
    const toSel = TextSelection.near(state.doc.resolve(end), -1);
    const rangeSel = TextSelection.create(state.doc, fromSel.from, Math.max(fromSel.from, toSel.to));
    editor.view.dispatch(state.tr.setSelection(rangeSel));
  } else {
    editor.view.dispatch(state.tr.setSelection(fromSel));
  }
  editor.view.focus();
  return true;
}

function unwrapContainersForTransform(
  editor: Editor,
  target: ResolvedBlockTarget,
  keepList = false
): void {
  if (!keepList && target.listItemType) {
    editor.commands.liftListItem(target.listItemType);
  }
  if (editor.isActive("callout")) {
    editor.commands.lift("callout");
  }
  if (editor.isActive("blockquote")) {
    editor.commands.lift("blockquote");
  }
}

export function applyBlockTurnInto(
  editor: Editor,
  target: ResolvedBlockTarget,
  kind: BlockTurnIntoKind
): void {
  if (target.node.isAtom) return;
  focusResolvedBlock(editor, target);

  if (kind === "paragraph") {
    unwrapContainersForTransform(editor, target);
    editor.chain().focus().setParagraph().run();
  } else if (kind === "h1" || kind === "h2" || kind === "h3" || kind === "h4") {
    const level = Number(kind[1]) as 1 | 2 | 3 | 4;
    unwrapContainersForTransform(editor, target);
    editor.chain().focus().setHeading({ level }).run();
  } else if (kind === "bulletList") {
    if (editor.isActive("callout")) editor.commands.lift("callout");
    if (!editor.isActive("bulletList")) editor.chain().focus().toggleBulletList().run();
  } else if (kind === "orderedList") {
    if (editor.isActive("callout")) editor.commands.lift("callout");
    if (!editor.isActive("orderedList")) editor.chain().focus().toggleOrderedList().run();
  } else if (kind === "taskList") {
    if (editor.isActive("callout")) editor.commands.lift("callout");
    if (!editor.isActive("taskList")) editor.chain().focus().toggleTaskList().run();
  } else if (kind === "codeBlock") {
    unwrapContainersForTransform(editor, target);
    editor.chain().focus().setCodeBlock().run();
  } else if (kind === "callout") {
    if (target.listItemType) editor.commands.liftListItem(target.listItemType);
    if (editor.isActive("blockquote")) editor.commands.lift("blockquote");
    if (editor.isActive("callout")) {
      editor.chain().focus().lift("callout").run();
    } else {
      editor.chain().focus().wrapIn("callout", { tone: "info" }).run();
    }
  } else if (kind === "blockquote") {
    if (target.listItemType) editor.commands.liftListItem(target.listItemType);
    if (editor.isActive("callout")) editor.commands.lift("callout");
    if (editor.isActive("blockquote")) {
      editor.chain().focus().lift("blockquote").run();
    } else {
      editor.chain().focus().wrapIn("blockquote").run();
    }
  }
}

export function serializeBlockMarkdown(
  target: ResolvedBlockTarget,
  serializers: Record<string, MarkdownNodeSerializer>
): string {
  const json = target.node.toJSON();
  if (target.listItemType === "taskItem") {
    return editorJsonToMarkdown(
      { type: "doc", content: [{ type: "taskList", content: [json] }] },
      serializers
    );
  }
  if (target.listItemType === "listItem") {
    return editorJsonToMarkdown(
      { type: "doc", content: [{ type: "bulletList", content: [json] }] },
      serializers
    );
  }
  return editorJsonToMarkdown({ type: "doc", content: [json] }, serializers);
}

export function deleteResolvedBlock(editor: Editor, target: ResolvedBlockTarget): void {
  const { state } = editor;
  const from = target.pos;
  const to = Math.min(state.doc.content.size, target.pos + target.node.nodeSize);
  const tr = state.tr.delete(from, to);
  if (tr.doc.childCount === 0) {
    const emptyP = state.schema.nodes.paragraph.create();
    tr.insert(0, emptyP);
  }
  editor.view.dispatch(tr.scrollIntoView());
  editor.view.focus();
}

export function indentResolvedListItem(
  editor: Editor,
  target: ResolvedBlockTarget,
  dir: "in" | "out"
): void {
  if (!target.listItemType) return;
  focusResolvedBlock(editor, target);
  if (dir === "in") {
    editor.chain().focus().sinkListItem(target.listItemType).run();
  } else {
    editor.chain().focus().liftListItem(target.listItemType).run();
  }
}

export function insertBlockBelow(
  editor: Editor,
  target: ResolvedBlockTarget,
  plugin: EditorBlockPlugin
): void {
  const insertPos = Math.min(
    editor.state.doc.content.size,
    target.topLevelPos + target.topLevelNode.nodeSize
  );

  if (plugin.id === "divider" || plugin.id === "markdownTable") {
    editor.chain().focus().setTextSelection(insertPos).run();
    plugin.run(editor);
  } else {
    const tr = editor.state.tr.insert(insertPos, editor.state.schema.nodes.paragraph.create());
    tr.setSelection(TextSelection.near(tr.doc.resolve(insertPos + 1)));
    editor.view.dispatch(tr.scrollIntoView());
    editor.view.focus();
    plugin.run(editor);
  }
}

export function reorderResolvedBlock(
  editor: Editor,
  target: ResolvedBlockTarget,
  drop: DropTargetState
): boolean {
  const from = target.pos;
  const to = from + target.node.nodeSize;
  if (drop.insertBeforePos >= from && drop.insertBeforePos <= to) return false;

  const { state } = editor;
  const movingNode = state.doc.nodeAt(from);
  if (!movingNode) return false;

  let tr = state.tr.delete(from, to);
  const mappedPos = tr.mapping.map(drop.insertBeforePos);
  tr = tr.insert(mappedPos, movingNode);
  editor.view.dispatch(tr.scrollIntoView());
  editor.view.focus();
  return true;
}
