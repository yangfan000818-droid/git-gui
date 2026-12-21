import type { FileDiff } from "./gitTypes";

export type { DiffLine, FileDiff, Hunk, LineKind } from "./gitTypes";

export interface DiffTreeNode {
  name: string;
  path: string;
  children: DiffTreeNode[];
  file: FileDiff | null;
}

/** 构造目录树，合并连续单子目录（如 scheme/models），并按目录优先、字典序排序。 */
export function buildCompressedDiffTree(files: FileDiff[]): DiffTreeNode[] {
  const root: DiffTreeNode = { name: "", path: "", children: [], file: null };
  for (const f of files) {
    const parts = f.path.split("/");
    let node = root;
    for (let i = 0; i < parts.length; i++) {
      const name = parts[i];
      const isFile = i === parts.length - 1;
      const fullPath = parts.slice(0, i + 1).join("/");
      let child = node.children.find(
        (c) => c.name === name && (c.file !== null) === isFile,
      );
      if (!child) {
        child = {
          name,
          path: fullPath,
          children: [],
          file: isFile ? f : null,
        };
        node.children.push(child);
      }
      node = child;
    }
  }

  const compress = (nodes: DiffTreeNode[]) => {
    for (const n of nodes) {
      if (n.file !== null) continue;
      compress(n.children);
      while (n.children.length === 1 && n.children[0].file === null) {
        const only = n.children[0];
        n.name = `${n.name}/${only.name}`;
        n.path = only.path;
        n.children = only.children;
      }
    }
  };

  const sort = (nodes: DiffTreeNode[]) => {
    nodes.sort((a, b) => {
      const aIsDir = a.file === null;
      const bIsDir = b.file === null;
      if (aIsDir !== bIsDir) return aIsDir ? -1 : 1;
      return a.name.localeCompare(b.name);
    });
    for (const n of nodes) sort(n.children);
  };

  compress(root.children);
  sort(root.children);
  return root.children;
}

/** 按树展示顺序拍平文件列表，供大窗上/下切换使用。 */
export function flattenTreeFiles(nodes: DiffTreeNode[]): FileDiff[] {
  const out: FileDiff[] = [];
  const walk = (list: DiffTreeNode[]) => {
    for (const n of list) {
      if (n.file) out.push(n.file);
      else walk(n.children);
    }
  };
  walk(nodes);
  return out;
}

/** 统计文件全部 hunk 的新增/删除行数。 */
export function diffStats(file: FileDiff): { added: number; removed: number } {
  let added = 0;
  let removed = 0;
  for (const h of file.hunks) {
    for (const l of h.lines) {
      if (l.kind === "Added") added++;
      else if (l.kind === "Removed") removed++;
    }
  }
  return { added, removed };
}

/** 判断 diff 是否表示文件被删除。 */
export function isDeletedFileDiff(file: FileDiff): boolean {
  const header = file.header_raw ?? "";
  if (/^deleted file mode\b/m.test(header)) return true;
  if (!/^\+\+\+ \/dev\/null\s*$/m.test(header)) return false;
  if (file.hunks.length === 0) return true;
  return file.hunks.every((h) => h.lines.every((l) => l.kind === "Removed"));
}

/** 单行的变更标记: added=纯新增, modified=改动(old 为对应的旧行,供展开对照)。 */
export type LineMark = { kind: "added" | "modified"; old: string[] };

/** 把 diff hunk 映射成逐行标记: 同一变更块里有删有增=modified, 只增=added, 只删=删除点。 */
export function computeFileMarks(fd: FileDiff): {
  lineMarks: Map<number, LineMark>;
  deletedAt: Map<number, string[]>;
  changeAnchors: number[];
} {
  const lineMarks = new Map<number, LineMark>();
  const deletedAt = new Map<number, string[]>();
  const anchorSet = new Set<number>();

  for (const h of fd.hunks) {
    let newLine = h.new_start; // 该 hunk 第一行对应的新文件行号(1-based)
    let i = 0;
    const L = h.lines;
    while (i < L.length) {
      if (L[i].kind === "Context") {
        newLine++;
        i++;
        continue;
      }
      // 收集一段连续的非上下文行(删/增混合)
      const removed: string[] = [];
      const added: { line: number; content: string }[] = [];
      while (i < L.length && L[i].kind !== "Context") {
        if (L[i].kind === "Removed") {
          removed.push(L[i].content);
        } else {
          added.push({ line: newLine, content: L[i].content });
          newLine++;
        }
        i++;
      }
      if (added.length > 0) {
        const kind = removed.length > 0 ? "modified" : "added";
        anchorSet.add(added[0].line);
        for (const a of added) {
          lineMarks.set(a.line, { kind, old: removed });
        }
      } else if (removed.length > 0) {
        const anchor = newLine - 1; // 删除发生在该工作区行之后(0=首行前)
        deletedAt.set(anchor, [...(deletedAt.get(anchor) ?? []), ...removed]);
        anchorSet.add(anchor);
      }
    }
  }

  const changeAnchors = [...anchorSet].sort((a, b) => a - b);
  return { lineMarks, deletedAt, changeAnchors };
}
