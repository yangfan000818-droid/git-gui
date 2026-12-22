export interface AppearanceSettings {
  theme: string;
  density: string;
  font_size: string;
  animations_enabled: boolean;
  scanline_enabled: boolean;
  glow_intensity: string;
  background_transparency: number;
}

export type FileState =
  "Staged" | "Modified" | "Untracked" | "StagedAndModified";
export type LineKind = "Context" | "Added" | "Removed";

export interface DiffLine {
  kind: LineKind;
  content: string;
}

export interface Hunk {
  old_start: number;
  new_start: number;
  heading: string;
  lines: DiffLine[];
  raw: string;
}

export interface FileDiff {
  path: string;
  binary: boolean;
  hunks: Hunk[];
  header_raw: string;
}

export interface FileStatus {
  path: string;
  state: FileState;
}

export type SubStatus =
  "Clean" | "Dirty" | "Detached" | "Uninitialized" | "Unavailable";

export interface Submodule {
  name: string;
  path: string;
  status: SubStatus;
  snapshot: RepoStatus | null;
  warning: string | null;
}

export interface RepoStatus {
  branch: string | null;
  upstream: string | null;
  behind: number;
  ahead: number;
  dirty: boolean;
  conflicted: string[];
  files: FileStatus[];
  submodules: Submodule[];
  integration: IntegrationKind;
}

export interface FileEntry {
  path: string;
  state: FileState;
}

export interface RepoView {
  path: string;
  label: string;
  isMain: boolean;
  parentPath: string | null;
  depth: number;
  subRelPath: string | null;
  subStatus: SubStatus | null;
  branch: string | null;
  ahead: number;
  behind: number;
  unstaged: FileEntry[];
  staged: FileEntry[];
  /// 未合并文件(冲突)。子仓库的冲突只能从这里发现 —— 顶层 banner 只探测主仓库。
  conflicted: string[];
  /// 进行中的整合。冲突解完但没点「继续」时 conflicted 会空,靠这个字段仓库才不会从 UI 上消失。
  integration: IntegrationKind;
}

export interface PrecommitWarning {
  kind:
    "SensitiveInfo" | "ConflictMarker" | "LargeFile" | "DebugResidue" | "Todo";
  file: string;
  line: number | null;
  detail: string;
}

export interface PrecommitReport {
  warnings: PrecommitWarning[];
}

export type ToastKind = "success" | "error" | "info";
export type UndoAction = { kind: string; mode?: string } & Record<
  string,
  unknown
>;

export interface StashRef {
  label: string;
}

export type ConflictKind =
  | "BothModified"
  | "ModifyDelete"
  | "DeleteModify"
  | "AddAdd"
  | "Binary"
  | "Submodule"
  | "Symlink"
  | "AddedByUs"
  | "AddedByThem"
  | "BothDeleted";
export type IntegrationKind =
  "Merge" | "Rebase" | "CherryPick" | "Revert" | "None";

export interface ConflictFile {
  path: string;
  kind: ConflictKind;
}

export interface ConflictState {
  kind: IntegrationKind;
  files: ConflictFile[];
  autostash: StashRef | null;
  restore_warning?: string | null;
}

export interface BranchDiff {
  repoPath?: string;
  branch: string;
  files: FileDiff[];
}

export interface LogEntry {
  sha: string;
  full_sha: string;
  message: string;
  author: string;
  date: string;
}

export interface CompareResult {
  repoPath: string;
  branch: string;
  branchRef: string;
  isRemote: boolean;
  incoming: LogEntry[];
  outgoing: LogEntry[];
}

export type PushOutcome = "Success" | "NoUpstream" | "NonFastForward";
