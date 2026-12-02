/*
 * Logical Sessions surface (hoxay-plugins program #472 T6, issue #981,
 * ADR-0011 boundary): the host's `rebuildup.sessions` plugin
 * (`herdr-plugins.session/v1`) owns the harness/provider/execution-
 * independent logical session ledger. This surface consumes
 * `capability`/`list`/`show` read-only through the plugin boundary —
 * plugin state files are never read directly and no mutation command
 * is offered.
 *
 * `list` rows are compact summaries; expanding a row lazily fetches
 * `show` for bindings/executions/external_refs. Bindings in the
 * `herdr.agent_session:` namespace resolve to a live snapshot pane
 * when the native agent session still exists — jump navigates via the
 * same selectWorkspace + pane.focus path as the goto picker. Anything
 * unresolvable renders read-only; the logical layer never verifies
 * native liveness, so a stale binding is shown, not hidden.
 */
import { useCallback, useEffect, useMemo, useState } from "react";

import { StatusBadge, type StatusBadgeStatus } from "./ui/status-badge";
import { Button } from "./ui/button";
import { RefreshIcon } from "./ui/refresh-icon";
import {
  fetchSessionDetail,
  herdrAgentSessionFromBinding,
  refreshSessions,
  resolveSessionBindingTarget,
  useSessionDetail,
  useSessionsState,
  type SessionBindingTarget,
  type SessionDetail,
  type SessionNativeBinding,
  type SessionsMachineState,
  type SessionsUnavailableReason,
  type SessionSummary,
} from "../shell/sessions";
import {
  callRpc,
  ensureMachine,
  selectWorkspace,
  useBridgeState,
} from "../shell/bridge";
import type { SessionSnapshot } from "../../shared/protocol";
import { focusPaneTerminal } from "~/lib/focusHandoff";

const UNAVAILABLE_LABELS: Record<SessionsUnavailableReason, string> = {
  not_installed: "sessions plugin not installed",
  disabled: "sessions plugin disabled",
  incompatible: "sessions contract incompatible",
  unreachable: "sessions host unreachable",
  error: "sessions unavailable",
};

function sessionStatusBadge(status: string): StatusBadgeStatus {
  switch (status) {
    case "active":
      return "info";
    case "closed":
      return "neutral";
    case "transferred":
    case "forked":
      return "warning";
    default:
      return status === "" ? "neutral" : "warning";
  }
}

function shortId(id: string): string {
  return id.length > 14 ? `${id.slice(0, 12)}…` : id;
}

function formatTime(iso: string): string {
  if (iso === "") return "—";
  const ms = Date.parse(iso);
  if (Number.isNaN(ms)) return iso;
  return new Date(ms).toLocaleString();
}

/* ------------------------------ detail rows --------------------------- */

function BindingRow({
  machine,
  binding,
  snapshot,
}: {
  machine: string;
  binding: SessionNativeBinding;
  snapshot: SessionSnapshot | null;
}) {
  const agentSession = herdrAgentSessionFromBinding(binding);
  const target: SessionBindingTarget | null = useMemo(
    () => resolveSessionBindingTarget(machine, binding, snapshot ?? null),
    [machine, binding, snapshot],
  );
  const jump = useCallback(() => {
    if (target === null) return;
    selectWorkspace(target.machine, target.workspaceId);
    void ensureMachine(target.machine)
      .then(() => callRpc(target.machine, "pane.focus", { pane_id: target.paneId }))
      .then(() => focusPaneTerminal())
      .catch(() => {});
  }, [target]);
  return (
    <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 rounded border border-border/50 px-2 py-1 text-2xs">
      <StatusBadge size="sm" status={binding.status === "active" ? "ok" : "neutral"}>
        {binding.status}
      </StatusBadge>
      <span className="font-medium">{binding.kind}</span>
      <span className="min-w-0 truncate font-mono text-muted-foreground">
        {binding.sessionNamespace} :: {binding.sessionRef}
      </span>
      {binding.cwd !== null ? (
        <span className="min-w-0 truncate font-mono text-muted-foreground/70">{binding.cwd}</span>
      ) : null}
      {agentSession !== null ? (
        target !== null ? (
          <Button size="xs" variant="ghost" onClick={jump}>
            Open pane
          </Button>
        ) : (
          <span className="text-muted-foreground/70">native session not found</span>
        )
      ) : null}
    </div>
  );
}

function DetailSection({
  machine,
  sessionId,
}: {
  machine: string;
  sessionId: string;
}) {
  const detail = useSessionDetail(machine, sessionId);
  const bridge = useBridgeState();
  const snapshot = bridge.snapshots[machine] ?? null;

  useEffect(() => {
    if (detail.kind === "idle") void fetchSessionDetail(machine, sessionId);
  }, [machine, sessionId, detail.kind]);

  if (detail.kind === "idle" || detail.kind === "loading") {
    return <p className="py-2 text-center text-2xs text-muted-foreground">loading session…</p>;
  }
  if (detail.kind === "error") {
    return (
      <p className="py-2 text-center text-2xs text-muted-foreground">
        {detail.summary}
        {detail.detail !== null ? ` — ${detail.detail}` : ""}
      </p>
    );
  }
  return <SessionDetailView machine={machine} detail={detail.session} snapshot={snapshot} />;
}

function SessionDetailView({
  machine,
  detail,
  snapshot,
}: {
  machine: string;
  detail: SessionDetail;
  snapshot: SessionSnapshot | null;
}) {
  return (
    <div className="flex min-w-0 flex-col gap-2 border-t border-border/50 px-2 py-2">
      {detail.objective.note !== null || detail.objective.refs.length > 0 ? (
        <div className="flex min-w-0 flex-col gap-0.5 text-2xs">
          {detail.objective.note !== null ? (
            <p className="min-w-0 text-muted-foreground">{detail.objective.note}</p>
          ) : null}
          {detail.objective.refs.length > 0 ? (
            <p className="min-w-0 truncate font-mono text-muted-foreground/70">
              refs: {detail.objective.refs.join(", ")}
            </p>
          ) : null}
        </div>
      ) : null}
      {detail.parent !== null ? (
        <p className="text-2xs text-muted-foreground">
          parent {shortId(detail.parent.sessionId)} ({detail.parent.relationship})
        </p>
      ) : null}
      {detail.bindings.length > 0 ? (
        <div className="flex min-w-0 flex-col gap-1">
          <span className="text-2xs font-medium uppercase tracking-wide text-muted-foreground">
            bindings
          </span>
          {detail.bindings.map((binding) => (
            <BindingRow
              key={binding.bindingId}
              machine={machine}
              binding={binding}
              snapshot={snapshot}
            />
          ))}
        </div>
      ) : null}
      {detail.executions.length > 0 ? (
        <div className="flex min-w-0 flex-col gap-1">
          <span className="text-2xs font-medium uppercase tracking-wide text-muted-foreground">
            executions
          </span>
          {detail.executions.map((execution) => (
            <div
              key={execution.seq}
              className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-0.5 text-2xs text-muted-foreground"
            >
              <span className="font-mono">#{execution.seq}</span>
              <span>{execution.runtime}</span>
              {execution.host !== null ? <span>{execution.host}</span> : null}
              <span>{execution.surface.kind}</span>
              {execution.route !== null ? (
                <span className="font-mono">{execution.route}</span>
              ) : null}
              {execution.intent !== null ? <span>intent: {execution.intent}</span> : null}
              <span className="text-muted-foreground/60">{formatTime(execution.observedAt)}</span>
            </div>
          ))}
        </div>
      ) : null}
      {detail.externalRefs.length > 0 ? (
        <div className="flex min-w-0 flex-col gap-0.5">
          <span className="text-2xs font-medium uppercase tracking-wide text-muted-foreground">
            external refs
          </span>
          {detail.externalRefs.map((ref) => (
            <p key={`${ref.kind}:${ref.value}`} className="min-w-0 truncate font-mono text-2xs text-muted-foreground">
              {ref.kind}={ref.value}
            </p>
          ))}
        </div>
      ) : null}
      <p className="text-2xs text-muted-foreground/60">
        rev {detail.revision} · origin {detail.origin} · updated {formatTime(detail.updatedAt)}
      </p>
    </div>
  );
}

/* ------------------------------ surface ------------------------------- */

export interface SessionsSurfaceViewProps {
  machine: string;
  state: SessionsMachineState;
  expandedId: string | null;
  refreshing: boolean;
  onRefresh: () => void;
  onToggle: (sessionId: string) => void;
}

function SessionRow({
  machine,
  summary,
  expanded,
  onToggle,
}: {
  machine: string;
  summary: SessionSummary;
  expanded: boolean;
  onToggle: (sessionId: string) => void;
}) {
  return (
    <div className="flex min-w-0 flex-col rounded-md border border-border/60">
      {/* oxlint-disable-next-line herdr-t3/no-raw-control -- composite selection row (badges + metadata), same pattern as HandoffsSurface rows */}
      <button
        type="button"
        className="flex min-w-0 items-center gap-2 px-2 py-1.5 text-left hover:bg-accent/40"
        onClick={() => onToggle(summary.id)}
        aria-expanded={expanded}
      >
        <StatusBadge size="sm" status={sessionStatusBadge(summary.status)}>
          {summary.status}
        </StatusBadge>
        <span className="shrink-0 font-mono text-2xs">{shortId(summary.id)}</span>
        <span className="min-w-0 flex-1 truncate text-2xs text-muted-foreground">
          {summary.origin}
          {summary.parent !== null ? ` · parent ${shortId(summary.parent)}` : ""}
        </span>
        <span className="shrink-0 text-2xs text-muted-foreground/70">
          {summary.bindings}b/{summary.executions}e
          {summary.lastRuntime !== null ? ` · ${summary.lastRuntime}` : ""}
        </span>
        <span className="shrink-0 text-2xs text-muted-foreground/60">
          {formatTime(summary.updatedAt)}
        </span>
      </button>
      {expanded ? (
        <DetailSection machine={machine} sessionId={summary.id} />
      ) : null}
    </div>
  );
}

export function SessionsSurfaceView({
  machine,
  state,
  expandedId,
  refreshing,
  onRefresh,
  onToggle,
}: SessionsSurfaceViewProps) {
  const status = state.status;
  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex h-full min-h-0 flex-col overflow-y-auto p-3">
        <div className="flex items-start justify-between gap-2">
          <p className="text-2xs text-muted-foreground">
            Logical sessions from the rebuildup.sessions plugin — a
            harness/provider/execution-independent ledger. Read-only:
            bindings link native sessions; executions record where the
            logical session ran.
          </p>
          <Button
            size="xs"
            variant="ghost"
            onClick={onRefresh}
            disabled={refreshing}
            aria-label="Refresh sessions"
          >
            <RefreshIcon refreshing={refreshing} />
            Refresh
          </Button>
        </div>

        {status.kind === "loading" ? (
          <p className="py-4 text-center text-xs text-muted-foreground">
            loading sessions…
          </p>
        ) : status.kind === "unavailable" ? (
          <p className="py-4 text-center text-xs text-muted-foreground">
            {UNAVAILABLE_LABELS[status.reason]}
            {status.detail !== undefined ? ` — ${status.detail}` : ""}
          </p>
        ) : (
          <div className="flex min-w-0 flex-col gap-1.5">
            {state.listError !== null ? (
              <p className="rounded-md border border-border/60 px-2 py-1 text-2xs text-muted-foreground">
                refresh failed: {state.listError.summary}
                {state.listError.detail !== null ? ` — ${state.listError.detail}` : ""}
              </p>
            ) : null}
            {state.sessions.length === 0 ? (
              <p className="py-4 text-center text-xs text-muted-foreground">
                {state.total === 0 || state.total === null
                  ? "no logical sessions recorded on this host"
                  : `${state.sessions.length} of ${state.total} sessions shown`}
              </p>
            ) : (
              <>
                {state.total !== null && state.total > state.sessions.length ? (
                  <p className="text-2xs text-muted-foreground/70">
                    showing {state.sessions.length} of {state.total} sessions
                  </p>
                ) : null}
                {state.sessions.map((summary) => (
                  <SessionRow
                    key={summary.id}
                    machine={machine}
                    summary={summary}
                    expanded={expandedId === summary.id}
                    onToggle={onToggle}
                  />
                ))}
              </>
            )}
            <p className="mt-auto pt-2 text-2xs text-muted-foreground/60">
              contract {status.contract} · plugin rebuildup.sessions v
              {status.version || "?"}
            </p>
          </div>
        )}
      </div>
    </div>
  );
}

export function SessionsSurface({ machine }: { machine: string }) {
  const state = useSessionsState(machine);
  const [expandedId, setExpandedId] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState(false);

  useEffect(() => {
    if (state.status.kind === "loading") void refreshSessions(machine);
  }, [machine, state.status.kind]);

  const refresh = useCallback(() => {
    setRefreshing(true);
    void refreshSessions(machine).finally(() => setRefreshing(false));
  }, [machine]);

  const onToggle = useCallback((sessionId: string) => {
    setExpandedId((current) => (current === sessionId ? null : sessionId));
  }, []);

  return (
    <SessionsSurfaceView
      state={state}
      expandedId={expandedId}
      refreshing={refreshing}
      onRefresh={refresh}
      onToggle={onToggle}
      machine={machine}
    />
  );
}

/** Story fixture (issue #981): mounts the real `SessionsSurfaceView`
 * with prop-driven store state — bridge/plugin_call and store refresh
 * bypassed. Handlers are inert noops; `expandedId` stays caller-driven
 * so a story can pin one row open (an expanded row would attempt a
 * real `show` plugin_call, so fixtures keep `expandedId: null`). */
export function SessionsSurfaceFixture(
  props: Omit<SessionsSurfaceViewProps, "onRefresh" | "onToggle" | "refreshing"> & {
    refreshing?: boolean;
  },
) {
  return (
    <SessionsSurfaceView
      {...props}
      refreshing={props.refreshing ?? false}
      onRefresh={() => {}}
      onToggle={() => {}}
    />
  );
}
