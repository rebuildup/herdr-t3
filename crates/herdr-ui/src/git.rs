//! Plugin-backed Git store port (issue #667) — the Rust counterpart of
//! the `src/shell/git.ts` slice the source-control dialog consumes:
//! `capability`, `status`, `files`, `diff` reads plus the `stage`,
//! `unstage` and `commit` mutations, all through `plugin_call` frames
//! against `rebuildup.git` (`herdr-plugins.git/v1`, ADR-0011/0012).
//!
//! Scope note: the TS `GitSurface` is a six-section right-panel surface
//! (changes/commit/history/compare/sync/PRs). This port covers the
//! changes + commit workflow as a modal dialog; `log`, `compare`,
//! `branch`, `upstream`, `fetch`, `push`, `remote` and the `pr` forge
//! surface are a documented remainder — their absence is honest (no
//! dead controls), matching how #657 documented its unported rows.
//!
//! Capability honesty: every section gates on the host's advertised
//! `capability.commands` / `mutation_commands`; a `None` capability
//! means the probe itself failed (plugin missing/disabled/unreachable)
//! and `supports*` returns `None` — "still probing" in TS terms is
//! represented by the view's own probe state, not fabricated support.

use std::collections::HashSet;

use serde_json::Value;

pub const GIT_PLUGIN_ID: &str = "rebuildup.git";
pub const GIT_CONTRACT_PREFIX: &str = "herdr-plugins.git/";

/// `DiffBody` fetch bound — `maxBytes: 512 * 1024`.
pub const DIFF_MAX_BYTES: u64 = 512 * 1024;

/* ------------------------------ types -------------------------------- */

/// `GitUnavailableReason` — boundary-level unavailability (ADR-0011 §10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitUnavailableReason {
    NotInstalled,
    Disabled,
    Incompatible,
    Unreachable,
    Error,
}

impl GitUnavailableReason {
    /// `UNAVAILABLE_LABELS`.
    pub fn label(self) -> &'static str {
        match self {
            GitUnavailableReason::NotInstalled => "git plugin not installed",
            GitUnavailableReason::Disabled => "git plugin disabled",
            GitUnavailableReason::Incompatible => "git contract incompatible",
            GitUnavailableReason::Unreachable => "git host unreachable",
            GitUnavailableReason::Error => "git unavailable",
        }
    }
}

/// `GitStatusState` — `Loading`/`Ready`/`Unavailable`/`RepoError`.
#[derive(Debug, Clone, PartialEq)]
pub enum GitStatusState {
    Loading,
    Ready(GitStatusReport),
    Unavailable {
        reason: GitUnavailableReason,
        detail: String,
    },
    RepoError {
        /// Plugin-reported `error.kind` (or a classified fallback like
        /// `git_error`); kept as an open string like the TS union.
        code: String,
        detail: String,
    },
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GitRepoInfo {
    pub root: String,
    pub git_dir: String,
    pub git_common_dir: String,
    pub bare: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GitBranchInfo {
    pub name: String,
    pub detached: bool,
    pub upstream: Option<String>,
    pub ahead: Option<f64>,
    pub behind: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GitChangesInfo {
    pub staged: f64,
    pub unstaged: f64,
    pub untracked: f64,
    pub conflicted: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GitStatusReport {
    pub pane_id: String,
    pub generated_at: Option<String>,
    pub repo: GitRepoInfo,
    pub branch: GitBranchInfo,
    pub changes: GitChangesInfo,
    pub warnings: Vec<String>,
}

impl GitStatusReport {
    /// `total` changed count from `StatusBody`.
    pub fn total_changes(&self) -> f64 {
        self.changes.staged + self.changes.unstaged + self.changes.untracked + self.changes.conflicted
    }

    /// `linkedWorktree` — git dir differs from the common dir.
    pub fn linked_worktree(&self) -> bool {
        !self.repo.git_common_dir.is_empty()
            && !self.repo.git_dir.is_empty()
            && self.repo.git_dir != self.repo.git_common_dir
    }
}

/* ------------------------------- files -------------------------------- */

/// `GitFileKind` — kept as an open string like the TS union.
#[derive(Debug, Clone, PartialEq)]
pub struct GitFileEntry {
    pub path: String,
    pub old_path: Option<String>,
    /// Index/worktree status letters as reported (e.g. "M", " ", "?").
    pub index: Option<String>,
    pub worktree: Option<String>,
    pub kind: String,
    pub staged: bool,
    pub unstaged: bool,
    /// true/false for tracked entries, None for untracked/conflicted.
    pub binary: Option<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GitFilesResult {
    pub files: Vec<GitFileEntry>,
    pub pathspec: Vec<String>,
    pub repo_root: Option<String>,
    pub generated_at: Option<String>,
}

impl GitFileEntry {
    /// `groupOf` — staged/unstaged/untracked/conflicted bucket.
    pub fn group(&self) -> FileGroup {
        if self.kind == "conflicted" {
            FileGroup::Conflicted
        } else if self.kind == "untracked" || self.kind == "ignored" {
            FileGroup::Untracked
        } else if self.staged {
            FileGroup::Staged
        } else if self.unstaged {
            FileGroup::Unstaged
        } else {
            FileGroup::None
        }
    }

    /// `statusLetters` — the two-letter XY display.
    pub fn status_letters(&self) -> String {
        let index = self.index.as_deref().unwrap_or("");
        let worktree = self.worktree.as_deref().unwrap_or("");
        if index.is_empty() && worktree.is_empty() {
            return match self.kind.as_str() {
                "untracked" => "?".to_string(),
                "conflicted" => "U".to_string(),
                "added" => "A".to_string(),
                "deleted" => "D".to_string(),
                "renamed" => "R".to_string(),
                "copied" => "C".to_string(),
                _ => "M".to_string(),
            };
        }
        let combined = format!("{index}{worktree}");
        let trimmed = combined.trim_end();
        if trimmed.is_empty() {
            "M".to_string()
        } else {
            trimmed.to_string()
        }
    }

    /// `fileLabel` — renamed/copied show `old → new`.
    pub fn label(&self) -> String {
        if (self.kind == "renamed" || self.kind == "copied")
            && self.old_path.is_some()
        {
            return format!(
                "{} → {}",
                self.old_path.as_deref().unwrap_or(""),
                self.path
            );
        }
        self.path.clone()
    }
}

/// `FileGroup` — `GROUP_ORDER` order is the declaration order here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileGroup {
    Staged,
    Unstaged,
    Untracked,
    Conflicted,
    /// `groupOf` returned null — grouped nowhere (kept for fidelity).
    None,
}

impl FileGroup {
    pub const ORDER: [FileGroup; 4] = [
        FileGroup::Staged,
        FileGroup::Unstaged,
        FileGroup::Untracked,
        FileGroup::Conflicted,
    ];

    /// `GROUP_LABELS`.
    pub fn label(self) -> &'static str {
        match self {
            FileGroup::Staged => "Staged",
            FileGroup::Unstaged => "Unstaged",
            FileGroup::Untracked => "Untracked",
            FileGroup::Conflicted => "Conflicted",
            FileGroup::None => "",
        }
    }
}

/* -------------------------------- diff --------------------------------- */

/// `GitDiffFormat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitDiffFormat {
    Patch,
    Stat,
    NameStatus,
    Numstat,
}

impl GitDiffFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            GitDiffFormat::Patch => "patch",
            GitDiffFormat::Stat => "stat",
            GitDiffFormat::NameStatus => "name-status",
            GitDiffFormat::Numstat => "numstat",
        }
    }
}

/// `GitDiffField`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiffField {
    Output,
    StatOutput,
    NameStatusOutput,
    NumstatOutput,
    Diff,
    Stat,
}

impl DiffField {
    fn key(self) -> &'static str {
        match self {
            DiffField::Output => "output",
            DiffField::StatOutput => "stat_output",
            DiffField::NameStatusOutput => "name_status_output",
            DiffField::NumstatOutput => "numstat_output",
            DiffField::Diff => "diff",
            DiffField::Stat => "stat",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GitDiffResult {
    pub format: GitDiffFormat,
    pub text: String,
    pub staged: bool,
    pub truncated: bool,
    pub bytes: f64,
}

/* ---------------------------- capability ------------------------------ */

/// `GitCapability` — per-host probe result.
#[derive(Debug, Clone, PartialEq)]
pub struct GitCapability {
    pub contract_ok: bool,
    pub contract: String,
    pub commands: HashSet<String>,
    pub mutation_commands: HashSet<String>,
    pub read_only: bool,
}

/// `capability` TTLs — `CAPABILITY_TTL_MS` / `CAPABILITY_ERROR_TTL_MS`.
/// The dialog re-probes on every open (its lifetime is one open), so
/// these constants document the TS cache window rather than drive one.
pub const CAPABILITY_TTL_MS: u64 = 30_000;
pub const CAPABILITY_ERROR_TTL_MS: u64 = 10_000;

/// `REPO_ERROR_KINDS`.
const REPO_ERROR_KINDS: &[&str] = &[
    "not_a_repo",
    "bare_repo",
    "git_missing",
    "pane_not_found",
    "no_pane_cwd",
    "timeout",
    "git_error",
    "usage",
    // Forge kinds preserved verbatim through `classifyForgeError`.
    "gh_missing",
    "gh_error",
];

/* ------------------------------ helpers -------------------------------- */

fn is_record(v: &Value) -> bool {
    v.is_object()
}

fn num(v: Option<&Value>) -> Option<f64> {
    v.and_then(Value::as_f64).filter(|n| n.is_finite())
}

fn s(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).map(str::to_string)
}

fn str_array(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn contract_allowed(doc: &Value) -> bool {
    match doc.get("contract") {
        None | Some(Value::Null) => true,
        Some(Value::String(c)) => c.starts_with(GIT_CONTRACT_PREFIX),
        _ => false,
    }
}

/* ------------------------------- parsers ------------------------------- */

/// `gitStatusFromDoc` — defensive projection; `None` on foreign
/// contract or missing required fields.
pub fn git_status_from_doc(doc: &Value) -> Option<GitStatusReport> {
    if !contract_allowed(doc) {
        return None;
    }
    let repo = doc.get("repo").filter(|r| is_record(r))?;
    let branch = doc.get("branch").filter(|b| is_record(b))?;
    let changes = doc.get("changes").filter(|c| is_record(c))?;
    let pane_id = s(doc.get("pane_id"))?;
    let root = s(repo.get("root"))?;
    let warnings = doc
        .get("warnings")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|w| w.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    Some(GitStatusReport {
        pane_id,
        generated_at: s(doc.get("generated_at")),
        repo: GitRepoInfo {
            root,
            git_dir: s(repo.get("git_dir")).unwrap_or_default(),
            git_common_dir: s(repo.get("git_common_dir")).unwrap_or_default(),
            bare: repo.get("bare").and_then(Value::as_bool) == Some(true),
        },
        branch: GitBranchInfo {
            name: s(branch.get("name")).unwrap_or_else(|| "HEAD".to_string()),
            detached: branch.get("detached").and_then(Value::as_bool) == Some(true),
            upstream: s(branch.get("upstream")),
            ahead: num(branch.get("ahead")),
            behind: num(branch.get("behind")),
        },
        changes: GitChangesInfo {
            staged: num(changes.get("staged")).unwrap_or(0.0),
            unstaged: num(changes.get("unstaged")).unwrap_or(0.0),
            untracked: num(changes.get("untracked")).unwrap_or(0.0),
            conflicted: num(changes.get("conflicted")).unwrap_or(0.0),
        },
        warnings,
    })
}

/// `gitFilesFromDoc`.
pub fn git_files_from_doc(doc: &Value) -> Option<GitFilesResult> {
    if !contract_allowed(doc) {
        return None;
    }
    s(doc.get("pane_id"))?;
    let raw_files = doc.get("files")?.as_array()?;
    let mut files = Vec::new();
    for raw in raw_files {
        if !is_record(raw) {
            continue;
        }
        let Some(path) = s(raw.get("path")) else {
            continue;
        };
        let binary = raw.get("binary").and_then(Value::as_bool);
        files.push(GitFileEntry {
            path,
            old_path: s(raw.get("old_path")),
            index: s(raw.get("index")),
            worktree: s(raw.get("worktree")),
            kind: s(raw.get("kind")).unwrap_or_else(|| "modified".to_string()),
            staged: raw.get("staged").and_then(Value::as_bool) == Some(true),
            unstaged: raw.get("unstaged").and_then(Value::as_bool) == Some(true),
            binary,
        });
    }
    let pathspec = match doc.get("pathspec") {
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        Some(Value::String(p)) => vec![p.clone()],
        _ => Vec::new(),
    };
    Some(GitFilesResult {
        files,
        pathspec,
        repo_root: s(doc.get("repo_root")),
        generated_at: s(doc.get("generated_at")),
    })
}

fn format_for(doc_format: Option<&Value>, requested: GitDiffFormat) -> GitDiffFormat {
    match doc_format.and_then(Value::as_str) {
        Some("patch") => GitDiffFormat::Patch,
        Some("stat") => GitDiffFormat::Stat,
        Some("name-status") => GitDiffFormat::NameStatus,
        Some("numstat") => GitDiffFormat::Numstat,
        _ => requested,
    }
}

fn field_for_format(format: GitDiffFormat) -> DiffField {
    match format {
        GitDiffFormat::Patch => DiffField::Output,
        GitDiffFormat::Stat => DiffField::StatOutput,
        GitDiffFormat::NameStatus => DiffField::NameStatusOutput,
        GitDiffFormat::Numstat => DiffField::NumstatOutput,
    }
}

const ALL_DIFF_FIELDS: [DiffField; 6] = [
    DiffField::Output,
    DiffField::StatOutput,
    DiffField::NameStatusOutput,
    DiffField::NumstatOutput,
    DiffField::Diff,
    DiffField::Stat,
];

/// `gitDiffFromDoc` — 0.2.x output fields first, drifted Stage-1
/// `diff`/`stat` names after; an all-empty doc is still valid.
pub fn git_diff_from_doc(doc: &Value, requested: GitDiffFormat) -> Option<GitDiffResult> {
    if !contract_allowed(doc) {
        return None;
    }
    let format = format_for(doc.get("format"), requested);
    let preferred = field_for_format(format);
    // Drifted Stage-1 names map onto patch/stat only.
    let drift_for_format = match format {
        GitDiffFormat::Patch => Some(DiffField::Diff),
        GitDiffFormat::Stat => Some(DiffField::Stat),
        _ => None,
    };
    let mut candidates: Vec<DiffField> = vec![preferred];
    if let Some(d) = drift_for_format {
        candidates.push(d);
    }
    for f in [DiffField::Diff, DiffField::Stat] {
        if !candidates.contains(&f) {
            candidates.push(f);
        }
    }
    for f in ALL_DIFF_FIELDS {
        if !candidates.contains(&f) {
            candidates.push(f);
        }
    }
    let mut text = String::new();
    for candidate in &candidates {
        if let Some(v) = doc.get(candidate.key()).and_then(Value::as_str) {
            if !v.is_empty() {
                text = v.to_string();
                break;
            }
        }
    }
    let bytes = num(doc.get("bytes")).unwrap_or(text.chars().count() as f64);
    Some(GitDiffResult {
        format,
        text,
        staged: doc.get("staged").and_then(Value::as_bool) == Some(true),
        truncated: doc.get("truncated").and_then(Value::as_bool) == Some(true),
        bytes,
    })
}

/// `gitCapabilityFromDoc` — `None` on foreign/missing contract.
pub fn git_capability_from_doc(doc: &Value) -> Option<GitCapability> {
    let contract = doc.get("contract")?.as_str()?;
    if !contract.starts_with(GIT_CONTRACT_PREFIX) {
        return None;
    }
    Some(GitCapability {
        contract_ok: true,
        contract: contract.to_string(),
        commands: str_array(doc.get("commands")).into_iter().collect(),
        mutation_commands: str_array(doc.get("mutation_commands")).into_iter().collect(),
        read_only: doc.get("read_only").and_then(Value::as_bool) == Some(true),
    })
}

/// `GitMutationBase`.
#[derive(Debug, Clone, PartialEq)]
pub struct GitMutationBase {
    pub pane_id: String,
    pub repo_root: Option<String>,
    pub command: String,
}

/// `gitMutationFromDoc` — foreign contracts, `ok !== true`, a
/// mismatched `command`, or a missing `pane_id` all reject: a mutation
/// must never be reported as success on a malformed doc.
pub fn git_mutation_from_doc(doc: &Value, command: &str) -> Option<GitMutationBase> {
    if !contract_allowed(doc) {
        return None;
    }
    if doc.get("ok").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    if let Some(doc_command) = doc.get("command").and_then(Value::as_str) {
        if doc_command != command {
            return None;
        }
    }
    let pane_id = s(doc.get("pane_id"))?;
    Some(GitMutationBase {
        pane_id,
        repo_root: s(doc.get("repo_root")),
        command: command.to_string(),
    })
}

/// `GitCommitResult`.
#[derive(Debug, Clone, PartialEq)]
pub struct GitCommitResult {
    pub base: GitMutationBase,
    pub sha: String,
    pub summary: String,
}

/// `gitCommit` doc projection — `sha`/`summary` default to "" like TS.
pub fn git_commit_from_doc(doc: &Value) -> Option<GitCommitResult> {
    let base = git_mutation_from_doc(doc, "commit")?;
    Some(GitCommitResult {
        base,
        sha: s(doc.get("sha")).unwrap_or_default(),
        summary: s(doc.get("summary")).unwrap_or_default(),
    })
}

/* ------------------------- error classification ------------------------ */

/// `PluginBoundaryReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginBoundaryReason {
    NotInstalled,
    Disabled,
    Incompatible,
    Unreachable,
}

/// `pluginBoundaryReason` — the single boundary-code → reason table
/// shared by every plugin surface (issue #538). `plugin_timeout` and
/// `plugin_exec_failed` map to `unreachable`: the plugin process could
/// not be reached to completion — never a plugin-reported domain
/// failure. `plugin_error` is deliberately absent: it is the plugin's
/// own generic failure and stays a domain error.
pub fn plugin_boundary_reason(code: &str) -> Option<PluginBoundaryReason> {
    Some(match code {
        "plugin_not_installed" => PluginBoundaryReason::NotInstalled,
        "plugin_disabled" => PluginBoundaryReason::Disabled,
        "plugin_incompatible" | "plugin_unsupported_command" | "plugin_bad_output" => {
            PluginBoundaryReason::Incompatible
        }
        "plugin_host_unreachable"
        | "plugin_timeout"
        | "plugin_exec_failed"
        | "machine_unavailable"
        | "connect_failed"
        | "unreachable" => PluginBoundaryReason::Unreachable,
        _ => return None,
    })
}

/// `classifyGitError` result — boundary unavailability or a
/// plugin-side repository error.
#[derive(Debug, Clone, PartialEq)]
pub enum ClassifiedGitError {
    Unavailable {
        reason: PluginBoundaryReason,
        detail: String,
    },
    RepoError {
        code: String,
        detail: String,
    },
}

/// `classifyGitError` — boundary codes map via the shared table; known
/// plugin `kind`s stay verbatim; unknown codes degrade to `git_error`,
/// never a fake success.
pub fn classify_git_error(code: &str, detail: &str) -> ClassifiedGitError {
    if let Some(reason) = plugin_boundary_reason(code) {
        return ClassifiedGitError::Unavailable {
            reason,
            detail: detail.to_string(),
        };
    }
    let resolved = if REPO_ERROR_KINDS.contains(&code) {
        code.to_string()
    } else {
        "git_error".to_string()
    };
    ClassifiedGitError::RepoError {
        code: resolved,
        detail: detail.to_string(),
    }
}

/// `GitStatusState` from a classified error — the status-section
/// equivalent of `classifyGitError`'s return union.
pub fn git_status_from_error(error: &ClassifiedGitError) -> GitStatusState {
    match error {
        ClassifiedGitError::Unavailable { reason, detail } => GitStatusState::Unavailable {
            reason: match reason {
                PluginBoundaryReason::NotInstalled => GitUnavailableReason::NotInstalled,
                PluginBoundaryReason::Disabled => GitUnavailableReason::Disabled,
                PluginBoundaryReason::Incompatible => GitUnavailableReason::Incompatible,
                PluginBoundaryReason::Unreachable => GitUnavailableReason::Unreachable,
            },
            detail: detail.clone(),
        },
        ClassifiedGitError::RepoError { code, detail } => GitStatusState::RepoError {
            code: code.clone(),
            detail: detail.clone(),
        },
    }
}

/// `REPO_ERROR_LABELS` (+ forge kinds).
pub fn repo_error_label(code: &str) -> String {
    let label = match code {
        "not_a_repo" => "not a git repository",
        "bare_repo" => "bare repository (no work tree)",
        "git_missing" => "git not found on the host",
        "pane_not_found" => "pane no longer exists",
        "no_pane_cwd" => "pane has no working directory",
        "timeout" => "git command timed out",
        "usage" => "plugin usage error",
        "git_error" => "git error",
        "gh_missing" => "gh CLI not found on the host",
        "gh_error" => "gh error — check `gh auth status` on the host",
        other => return format!("git error ({other})"),
    };
    label.to_string()
}

/// `gitErrorText` — one-line classified reason for a failed call.
pub fn git_error_text(error: &ClassifiedGitError) -> String {
    match error {
        ClassifiedGitError::Unavailable { reason, .. } => match reason {
            PluginBoundaryReason::NotInstalled => {
                GitUnavailableReason::NotInstalled.label().to_string()
            }
            PluginBoundaryReason::Disabled => GitUnavailableReason::Disabled.label().to_string(),
            PluginBoundaryReason::Incompatible => {
                GitUnavailableReason::Incompatible.label().to_string()
            }
            PluginBoundaryReason::Unreachable => {
                GitUnavailableReason::Unreachable.label().to_string()
            }
        },
        ClassifiedGitError::RepoError { code, detail } => {
            if detail.is_empty() {
                repo_error_label(code)
            } else {
                format!("{} — {}", repo_error_label(code), detail)
            }
        }
    }
}

/// `supports` — `None` while the probe is in flight (capability not yet
/// resolved), `Some(false)` when the plugin does not advertise the
/// command, `Some(true)` when it does.
pub fn supports(cap: Option<&GitCapability>, command: &str) -> Option<bool> {
    let cap = cap?;
    Some(cap.commands.contains(command))
}

/// `supportsMutation` — same probe against `mutation_commands`.
pub fn supports_mutation(cap: Option<&GitCapability>, command: &str) -> Option<bool> {
    let cap = cap?;
    Some(cap.mutation_commands.contains(command))
}

/* ------------------------------ argv ----------------------------------- */

/// `pushOption` — under strict option parsing a `-`-prefixed value must
/// use the `--name=value` form.
pub fn push_option(args: &mut Vec<String>, name: &str, value: &str) {
    if value.starts_with('-') {
        args.push(format!("{name}={value}"));
    } else {
        args.push(name.to_string());
        args.push(value.to_string());
    }
}

/// `gitStageArgs`/`gitUnstageArgs` — identical argv; only the command
/// differs.
pub fn git_stage_args(pane_id: &str, all: bool, paths: &[String]) -> Vec<String> {
    let mut args = vec![pane_id.to_string()];
    if all {
        args.push("--all".to_string());
    }
    for path in paths {
        if !path.is_empty() {
            push_option(&mut args, "--path", path);
        }
    }
    args
}

/// `gitCommitArgs` — one `-m` per non-empty message, explicit
/// `--allow-empty` only; the plugin never guesses an empty commit.
pub fn git_commit_args(pane_id: &str, messages: &[String], allow_empty: bool) -> Vec<String> {
    let mut args = vec![pane_id.to_string()];
    for message in messages {
        if !message.trim().is_empty() {
            push_option(&mut args, "-m", message);
        }
    }
    if allow_empty {
        args.push("--allow-empty".to_string());
    }
    args
}

/// `diff` argv — `[pane] [--staged] [--format-flag] [--path …]
/// [--max-bytes N]`. The dialog requests patch format only.
pub fn git_diff_args(
    pane_id: &str,
    staged: bool,
    paths: &[String],
    max_bytes: Option<u64>,
) -> Vec<String> {
    let mut args = vec![pane_id.to_string()];
    if staged {
        args.push("--staged".to_string());
    }
    // `format === "patch"` emits no flag (the plugin default).
    for path in paths {
        if !path.is_empty() {
            push_option(&mut args, "--path", path);
        }
    }
    if let Some(bytes) = max_bytes {
        push_option(&mut args, "--max-bytes", &bytes.to_string());
    }
    args
}

/// `files` argv — `[pane] [--path …]`.
pub fn git_files_args(pane_id: &str, paths: &[String]) -> Vec<String> {
    let mut args = vec![pane_id.to_string()];
    for path in paths {
        if !path.is_empty() {
            push_option(&mut args, "--path", path);
        }
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn status_doc() -> Value {
        json!({
            "contract": "herdr-plugins.git/v1",
            "pane_id": "p1",
            "generated_at": "2025-01-01T00:00:00Z",
            "repo": {"root": "/repo", "git_dir": "/repo/.git", "git_common_dir": "/repo/.git", "bare": false},
            "branch": {"name": "main", "detached": false, "upstream": "origin/main", "ahead": 2, "behind": 1},
            "changes": {"staged": 1, "unstaged": 2, "untracked": 3, "conflicted": 0},
            "warnings": [],
        })
    }

    #[test]
    fn status_parse_and_foreign_contract() {
        let s = git_status_from_doc(&status_doc()).unwrap();
        assert_eq!(s.branch.name, "main");
        assert_eq!(s.total_changes(), 6.0);
        assert!(!s.linked_worktree());
        let foreign = json!({"contract": "other/v1", "pane_id": "p", "repo": {}, "branch": {}, "changes": {}});
        assert!(git_status_from_doc(&foreign).is_none());
    }

    #[test]
    fn files_parse_groups_and_letters() {
        let doc = json!({
            "contract": "herdr-plugins.git/v1",
            "pane_id": "p1",
            "files": [
                {"path": "a.rs", "index": "M", "worktree": " ", "kind": "modified", "staged": true, "unstaged": false},
                {"path": "b.rs", "kind": "untracked", "staged": false, "unstaged": true},
                {"path": "old.rs", "old_path": "older.rs", "kind": "renamed", "staged": true, "unstaged": false},
            ],
        });
        let f = git_files_from_doc(&doc).unwrap();
        assert_eq!(f.files[0].group(), FileGroup::Staged);
        assert_eq!(f.files[0].status_letters(), "M");
        assert_eq!(f.files[1].group(), FileGroup::Untracked);
        assert_eq!(f.files[1].status_letters(), "?");
        assert_eq!(f.files[2].label(), "older.rs → old.rs");
    }

    #[test]
    fn diff_field_fallback_order() {
        // Drifted Stage-1 `diff` field is found when 0.2.x fields absent.
        let doc = json!({
            "contract": "herdr-plugins.git/v1",
            "format": "patch",
            "diff": "patch text",
        });
        let d = git_diff_from_doc(&doc, GitDiffFormat::Patch).unwrap();
        assert_eq!(d.text, "patch text");
        assert_eq!(d.format, GitDiffFormat::Patch);
        // Empty doc is still valid with empty text.
        let empty = git_diff_from_doc(&json!({"contract": "herdr-plugins.git/v1"}), GitDiffFormat::Patch).unwrap();
        assert_eq!(empty.text, "");
    }

    #[test]
    fn capability_parse() {
        let doc = json!({
            "contract": "herdr-plugins.git/v1",
            "commands": ["status", "files", "diff"],
            "mutation_commands": ["stage", "commit"],
            "read_only": false,
        });
        let cap = git_capability_from_doc(&doc).unwrap();
        assert!(supports(Some(&cap), "status") == Some(true));
        assert!(supports(Some(&cap), "log") == Some(false));
        assert!(supports_mutation(Some(&cap), "commit") == Some(true));
        assert!(supports(None, "status").is_none());
        assert!(git_capability_from_doc(&json!({"contract": "x"})).is_none());
    }

    #[test]
    fn mutation_doc_validation() {
        let ok = json!({
            "contract": "herdr-plugins.git/v1",
            "ok": true,
            "command": "commit",
            "pane_id": "p1",
            "repo_root": "/repo",
            "sha": "abc123",
            "summary": "msg",
        });
        let c = git_commit_from_doc(&ok).unwrap();
        assert_eq!(c.sha, "abc123");
        // ok !== true rejects.
        let bad = json!({"contract": "herdr-plugins.git/v1", "ok": false, "pane_id": "p"});
        assert!(git_commit_from_doc(&bad).is_none());
        // Mismatched command rejects.
        let wrong = json!({"contract": "herdr-plugins.git/v1", "ok": true, "command": "push", "pane_id": "p"});
        assert!(git_mutation_from_doc(&wrong, "commit").is_none());
    }

    #[test]
    fn classify_boundary_and_repo_errors() {
        let b = classify_git_error("plugin_timeout", "deadline");
        assert!(matches!(
            b,
            ClassifiedGitError::Unavailable {
                reason: PluginBoundaryReason::Unreachable,
                ..
            }
        ));
        let r = classify_git_error("not_a_repo", "no git");
        assert!(matches!(
            r,
            ClassifiedGitError::RepoError { ref code, .. } if code == "not_a_repo"
        ));
        let u = classify_git_error("something_new", "?");
        assert!(matches!(
            u,
            ClassifiedGitError::RepoError { ref code, .. } if code == "git_error"
        ));
    }

    #[test]
    fn argv_builders() {
        assert_eq!(
            git_commit_args("p1", &["one".into(), " ".into(), "two".into()], true),
            vec!["p1", "-m", "one", "-m", "two", "--allow-empty"]
        );
        // `-`-prefixed values use `--name=value`.
        assert_eq!(
            git_stage_args("p1", false, &["-weird".to_string(), "ok.rs".to_string()]),
            vec!["p1", "--path=-weird", "--path", "ok.rs"]
        );
        assert_eq!(
            git_diff_args("p1", true, &["a.rs".into()], Some(1024)),
            vec!["p1", "--staged", "--path", "a.rs", "--max-bytes", "1024"]
        );
    }
}
