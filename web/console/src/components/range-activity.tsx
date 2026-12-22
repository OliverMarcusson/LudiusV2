import { type Admission, type Calls, type Polled, useAdmission, useCalls, useNow } from "@/lib/feeds"
import { cn } from "@/lib/utils"

function CallCounters({ state, now }: { state: Polled<Calls>; now: number }) {
  const { status, data: calls, at, error } = state
  const value = (n: number | undefined) => (n === undefined ? "–" : n.toLocaleString())
  const title =
    status === "ok"
      ? calls?.since && `OpenRouter requests since ${calls.since.toLocaleString()}`
      : status === "stale"
        ? `Last update failed (${error}); totals from ${at === null ? "unknown" : new Date(at).toLocaleTimeString()}`
        : status === "unavailable"
          ? `Counters unavailable: ${error}`
          : "Loading counters"
  return (
    <dl
      className="flex items-end gap-6 text-sm text-muted-foreground tabular-nums"
      title={title || undefined}
      aria-busy={status === "loading"}
    >
      <div className="flex flex-col-reverse">
        <dt>Decision calls</dt>
        <dd className={cn("text-3xl leading-tight font-semibold", status === "ok" && "text-foreground")}>{value(calls?.decision)}</dd>
      </div>
      <div className="flex flex-col-reverse">
        <dt>LLM calls</dt>
        <dd className={cn("text-3xl leading-tight font-semibold", status === "ok" && "text-foreground")}>{value(calls?.llm)}</dd>
      </div>
      {status === "stale" && at !== null && (
        <div className="text-stale">stale, {Math.max(0, Math.round((now - at) / 1000))} s old</div>
      )}
      {status === "unavailable" && <div className="text-lost">unavailable</div>}
    </dl>
  )
}

const ACTIVE_MS = 90_000

function ago(ms: number): string {
  const s = Math.max(0, Math.round(ms / 1000))
  if (s < 60) return `${s} s`
  if (s < 3600) return `${Math.floor(s / 60)} min`
  return `${Math.floor(s / 3600)} h ${Math.floor((s % 3600) / 60)} min`
}

function AdmissionProgress({ state, now }: { state: Polled<Admission>; now: number }) {
  const { status, data: a, at, error } = state
  if (a?.state === "none") return null
  if (!a || at === null) {
    return (
      <section
        aria-label="Admission progress"
        aria-busy={status === "loading"}
        className="text-sm text-muted-foreground"
      >
        <span className="font-medium text-foreground">Admission</span>{" "}
        {status === "loading" ? "loading" : <span className="text-lost">unavailable ({error})</span>}
      </section>
    )
  }
  const age = a.ageMs === null ? null : a.ageMs + (now - at)
  const st =
    a.state === "running" && age !== null && age >= ACTIVE_MS ? (a.inRun ? "stale" : "idle") : a.state
  const label =
    st === "running"
      ? a.inRun
        ? "Running"
        : "Running, between runs"
      : st === "completed"
        ? a.stopped
          ? "Stopped early, not admitted"
          : a.admitted === null
            ? "Completed"
            : a.admitted
              ? "Completed, admitted"
              : "Completed, rejected"
        : st === "stale"
          ? "No events mid-run: may be stuck or stopped"
          : "Idle: last run ended, batch finished or stopped"
  const dot = st === "running" ? "bg-live" : st === "stale" ? "bg-stale" : "bg-muted-foreground/50"
  return (
    <section
      aria-label="Admission progress"
      className="flex flex-wrap items-baseline gap-x-3 gap-y-1 text-sm text-muted-foreground tabular-nums"
    >
      <span className="font-medium text-foreground">Admission</span>
      <span className="flex items-center gap-1.5">
        <span className={cn("size-2 self-center rounded-full", dot)} aria-hidden />
        <span className={cn(st === "stale" && "text-stale", st === "running" && "text-foreground")}>
          {label}
        </span>
      </span>
      {a.task && <span className="font-medium text-foreground">{a.task}</span>}
      {a.variant !== null && a.run > 0 && (
        <span>
          {a.inRun || st === "running" ? "" : "last: "}variant {a.variant}, run {a.run}
        </span>
      )}
      {a.inRun && a.subgoal && (
        <span>
          step {a.step} · {a.subgoal}
          {a.action && ` · ${a.action}${a.result ? ` → ${a.result}` : ""}`}
        </span>
      )}
      {!a.inRun && a.status && <span>last run {a.status}</span>}
      {
        <span>
          {a.done} done, <span className={cn(a.failed > 0 && "text-stale")}>{a.failed} failed</span>
        </span>
      }
      {age !== null && <span>last event {ago(age)} ago</span>}
      {a.truncated && (
        <span title="The log is larger than the agent reads; counts cover its end only">partial log</span>
      )}
      {status === "stale" && (
        <span className="text-stale" title={error ?? undefined}>
          agent not answering, shown as of {ago(now - at)} ago
        </span>
      )}
    </section>
  )
}

/** Model call totals and template admission, for Status. */
export function RangeActivity() {
  const now = useNow()
  const calls = useCalls()
  const admission = useAdmission()
  return (
    <section aria-label="Model calls and admission" className="space-y-4 border-t pt-6">
      <CallCounters state={calls} now={now} />
      <AdmissionProgress state={admission} now={now} />
    </section>
  )
}
