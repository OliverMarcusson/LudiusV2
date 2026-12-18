import { useEffect, useMemo, useRef, useState } from "react";
import { ChevronDown, Play, RotateCcw, SlidersHorizontal, Square, Terminal } from "lucide-react";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Slider } from "@/components/ui/slider";
import { Switch } from "@/components/ui/switch";
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group";
import { cn } from "@/lib/utils";
import {
  type Catalog,
  type ClockPacing,
  type RunControl,
  type RunPhase,
  startRun,
  stopRun,
  unwarpClocks,
  useRunControl,
} from "@/lib/console";
import { Portrait } from "./portraits";

const DAY_CHOICES = ["1", "2", "3", "5"] as const;

function nextWeekdayAfter(isoDate: string): string {
  const parts = isoDate.split("-").map(Number);
  if (parts.length !== 3 || parts.some(Number.isNaN)) return isoDate;
  const d = new Date(Date.UTC(parts[0], parts[1] - 1, parts[2]));
  d.setUTCDate(d.getUTCDate() + 1);
  while (d.getUTCDay() === 0 || d.getUTCDay() === 6) {
    d.setUTCDate(d.getUTCDate() + 1);
  }
  return d.toISOString().slice(0, 10);
}

function suggestedStartDate(catalog: Catalog | null, fallback: string): string {
  const recordedDates = [
    ...(catalog?.latest?.map((d) => d.date) ?? []),
    ...(catalog?.index?.map((d) => d.date) ?? []),
  ].filter(Boolean);
  const newest = recordedDates.sort().at(-1);
  if (!newest || newest < fallback) return fallback;
  return nextWeekdayAfter(newest);
}

function socialLabel(value: number): string {
  if (value <= 0) return "Off";
  if (value < 0.85) return "Quiet";
  if (value <= 1.15) return "Normal";
  if (value < 1.85) return "Social";
  if (value < 2.6) return "Chatty";
  return "High";
}

function formatMultiplier(value: number): string {
  return `${Number(value.toFixed(2))}×`;
}

function summarizeActiveRun(ctrl: RunControl): string {
  if (ctrl.kind === "unwarp") return "Resetting range clocks to real time";
  const p = ctrl.params;
  if (!p) return ctrl.kind === "live" ? "Live run active" : "Warp run active";
  const parts: string[] = [];
  if (p.warp === false || ctrl.kind === "live") {
    parts.push(p.start ? `Live run (${p.start})` : "Live run (real clocks)");
  } else {
    parts.push(p.start ? `Warp from ${p.start} (${p.days ?? 1}d)` : "Warp run");
  }
  if (p.clock) parts.push(p.clock);
  if (typeof p.social === "number") {
    parts.push(p.social === 0 ? "gossip off" : `gossip ${formatMultiplier(p.social)}`);
  }
  return parts.join(" · ");
}

function summarizeActiveDetail(ctrl: RunControl): string {
  if (ctrl.stopping) {
    return ctrl.kind === "live"
      ? "Stopping workers…"
      : "Stopping workers and restoring real-time clocks…";
  }
  const p = ctrl.params;
  const bits: string[] = [];
  if (p?.users?.length) bits.push(`Personas: ${p.users.join(", ")}`);
  if (p?.assist === false) bits.push("assist off");
  if (p?.visual === true) bits.push("visual fallback on");
  if (p?.escalate === false) bits.push("escalation off");
  if (p?.decisionCap) bits.push(`decision cap ${p.decisionCap}`);
  if (p?.llmCap) bits.push(`LLM cap ${p.llmCap}`);
  return bits.length > 0 ? bits.join(" · ") : "Managed by console";
}

function parseOptionalInt(raw: string): number | null {
  const t = raw.trim();
  if (!t) return null;
  const n = Number.parseInt(t, 10);
  return Number.isFinite(n) ? n : null;
}

export function RunControls({
  catalog,
  runPhase,
}: {
  catalog: Catalog | null;
  runPhase: RunPhase;
}) {
  const state = useRunControl();
  const ctrl = state.data;
  const people = useMemo(() => catalog?.people ?? [], [catalog]);

  const [timeMode, setTimeMode] = useState<"warp" | "live">("warp");
  const [clock, setClock] = useState<ClockPacing>("compressed");
  const [startDate, setStartDate] = useState("");
  const [days, setDays] = useState("1");
  const [social, setSocial] = useState(1.0);
  const [selected, setSelected] = useState<string[] | null>(null);

  const [showAdvanced, setShowAdvanced] = useState(false);
  const [assist, setAssist] = useState(true);
  const [visual, setVisual] = useState(false);
  const [escalate, setEscalate] = useState(true);
  const [decisionCap, setDecisionCap] = useState("");
  const [llmCap, setLlmCap] = useState("");

  const [pending, setPending] = useState<"start" | "stop" | "unwarp" | null>(null);
  const [showLogs, setShowLogs] = useState(false);
  const [localError, setLocalError] = useState<string | null>(null);
  const logRef = useRef<HTMLPreElement>(null);

  const defaultStart = ctrl?.defaultStart ?? "";
  const recommended = useMemo(
    () => (defaultStart ? suggestedStartDate(catalog, defaultStart) : ""),
    [catalog, defaultStart],
  );
  const effectiveStartDate = startDate || recommended;

  const effectiveUsers = useMemo(() => {
    const all = people.map((p) => p.user);
    if (selected === null) return all;
    return selected.filter((u) => all.includes(u));
  }, [people, selected]);

  useEffect(() => {
    if (showLogs && logRef.current) {
      logRef.current.scrollTop = logRef.current.scrollHeight;
    }
  }, [showLogs, ctrl?.logs?.length]);

  if (!ctrl || !ctrl.enabled) return null;

  const warp = timeMode === "warp";
  const phaseActive = runPhase === "planning" || runPhase === "preparing" || runPhase === "running";
  const busy = ctrl.active || pending !== null;
  const advancedModified =
    !assist || visual || !escalate || decisionCap.trim() !== "" || llmCap.trim() !== "";

  function toggleUser(user: string) {
    setSelected((prev) => {
      const current = prev ?? people.map((p) => p.user);
      return current.includes(user)
        ? current.filter((u) => u !== user)
        : [...current, user];
    });
  }

  async function onStart(e: React.FormEvent) {
    e.preventDefault();
    if (warp && !effectiveStartDate) return;
    setLocalError(null);
    setPending("start");
    try {
      await startRun({
        warp,
        clock,
        start: warp ? effectiveStartDate : "",
        days: warp ? Number(days) : 1,
        users: effectiveUsers,
        social,
        assist,
        visual,
        escalate,
        decisionCap: parseOptionalInt(decisionCap),
        llmCap: parseOptionalInt(llmCap),
      });
      toast.success(
        warp
          ? `Warp run started (${effectiveStartDate}, ${days}d, ${clock})`
          : `Live run started for today (${clock}, real clocks)`,
      );
    } catch (err) {
      const msg = err instanceof Error ? err.message : "Failed to start run";
      setLocalError(msg);
      toast.error(msg);
    } finally {
      setPending(null);
    }
  }

  async function onStop() {
    setLocalError(null);
    setPending("stop");
    try {
      await stopRun();
      toast(
        ctrl?.kind === "live"
          ? "Stopping live run"
          : "Stopping run and resetting range clocks",
      );
    } catch (err) {
      const msg = err instanceof Error ? err.message : "Failed to stop run";
      setLocalError(msg);
      toast.error(msg);
    } finally {
      setPending(null);
    }
  }

  async function onUnwarp() {
    setLocalError(null);
    setPending("unwarp");
    try {
      await unwarpClocks();
      toast("Resetting range clocks to real time");
    } catch (err) {
      const msg = err instanceof Error ? err.message : "Failed to reset clocks";
      setLocalError(msg);
      toast.error(msg);
    } finally {
      setPending(null);
    }
  }

  const hasLogs = (ctrl.logs?.length ?? 0) > 0;
  const canStart =
    !busy &&
    !phaseActive &&
    effectiveUsers.length > 0 &&
    (!warp || Boolean(effectiveStartDate));

  return (
    <section
      aria-label="Run controls"
      className="overflow-hidden rounded-lg border bg-card"
    >
      {ctrl.active ? (
        <div className="flex flex-wrap items-center justify-between gap-4 p-4 sm:p-5">
          <div className="flex items-center gap-3">
            <span className="size-2 shrink-0 rounded-full bg-live" aria-hidden="true" />
            <div>
              <p className="text-sm font-medium">{summarizeActiveRun(ctrl)}</p>
              <p className="text-xs text-muted-foreground">
                {summarizeActiveDetail(ctrl)}
              </p>
            </div>
          </div>
          <div className="flex items-center gap-2">
            {hasLogs && (
              <Button
                type="button"
                variant="outline"
                size="sm"
                onClick={() => setShowLogs((v) => !v)}
              >
                <Terminal className="size-3.5" aria-hidden="true" />
                {showLogs ? "Hide output" : "Runner output"}
              </Button>
            )}
            <Button
              type="button"
              variant="destructive"
              size="sm"
              disabled={ctrl.stopping || pending === "stop"}
              onClick={onStop}
            >
              <Square className="size-3" aria-hidden="true" />
              {ctrl.stopping || pending === "stop" ? "Stopping…" : "Stop run"}
            </Button>
          </div>
        </div>
      ) : (
        <form onSubmit={onStart}>
          <div className="space-y-5 p-4 sm:p-5">
            {/* Row 1: Time mode, date/days, and pacing */}
            <div className="flex flex-wrap items-end gap-x-6 gap-y-4">
              <div>
                <span className="mb-1.5 block text-xs font-medium text-muted-foreground">
                  Clock mode
                </span>
                <ToggleGroup
                  type="single"
                  variant="outline"
                  size="sm"
                  spacing={0}
                  value={timeMode}
                  onValueChange={(v) => {
                    if (v === "warp" || v === "live") setTimeMode(v);
                  }}
                  aria-label="Clock mode"
                >
                  <ToggleGroupItem value="warp" className="h-9 px-3">
                    Warp time
                  </ToggleGroupItem>
                  <ToggleGroupItem value="live" className="h-9 px-3">
                    No warp (live)
                  </ToggleGroupItem>
                </ToggleGroup>
              </div>

              {warp ? (
                <>
                  <div className="w-40">
                    <label
                      htmlFor="warp-start-date"
                      className="mb-1.5 block text-xs font-medium text-muted-foreground"
                    >
                      Start date
                    </label>
                    <Input
                      id="warp-start-date"
                      type="date"
                      value={effectiveStartDate}
                      min={ctrl.defaultStart}
                      onChange={(e) => setStartDate(e.target.value)}
                      required
                      className="h-9 tabular-nums"
                    />
                  </div>

                  <div>
                    <span className="mb-1.5 block text-xs font-medium text-muted-foreground">
                      Simulated days
                    </span>
                    <ToggleGroup
                      type="single"
                      variant="outline"
                      size="sm"
                      spacing={0}
                      value={days}
                      onValueChange={(v) => {
                        if (v) setDays(v);
                      }}
                      aria-label="Simulated days"
                    >
                      {DAY_CHOICES.map((d) => (
                        <ToggleGroupItem
                          key={d}
                          value={d}
                          className="h-9 px-3 tabular-nums"
                        >
                          {d}d
                        </ToggleGroupItem>
                      ))}
                    </ToggleGroup>
                  </div>
                </>
              ) : (
                <div>
                  <span className="mb-1.5 block text-xs font-medium text-muted-foreground">
                    Run date
                  </span>
                  <div className="flex h-9 items-center gap-2 rounded-md border border-dashed bg-muted/35 px-3 text-sm">
                    <span className="font-medium tabular-nums">
                      {ctrl.today || "Today"}
                    </span>
                    <span className="text-xs text-muted-foreground">
                      Real VM clocks
                    </span>
                  </div>
                </div>
              )}

              <div>
                <span className="mb-1.5 block text-xs font-medium text-muted-foreground">
                  Day pacing
                </span>
                <ToggleGroup
                  type="single"
                  variant="outline"
                  size="sm"
                  spacing={0}
                  value={clock}
                  onValueChange={(v) => {
                    if (v === "compressed" || v === "realtime") setClock(v);
                  }}
                  aria-label="Day pacing"
                >
                  <ToggleGroupItem value="compressed" className="h-9 px-3">
                    Compressed
                  </ToggleGroupItem>
                  <ToggleGroupItem value="realtime" className="h-9 px-3">
                    Realtime
                  </ToggleGroupItem>
                </ToggleGroup>
              </div>
            </div>

            {/* Row 2: Gossip slider and personas */}
            <div className="flex flex-wrap items-start gap-x-8 gap-y-4 border-t pt-4">
              <div className="w-full sm:w-64">
                <div className="mb-2 flex items-baseline justify-between gap-2">
                  <label
                    htmlFor="gossip-slider"
                    className="text-xs font-medium text-muted-foreground"
                  >
                    Gossip &amp; social
                  </label>
                  <span className="text-xs font-medium tabular-nums text-foreground">
                    {socialLabel(social)} · {formatMultiplier(social)}
                  </span>
                </div>
                <Slider
                  id="gossip-slider"
                  aria-label="Gossip and social activity multiplier"
                  min={0}
                  max={3}
                  step={0.25}
                  value={[social]}
                  onValueChange={(v) => {
                    if (typeof v[0] === "number") setSocial(v[0]);
                  }}
                />
                <div className="mt-1.5 flex justify-between text-[11px] text-muted-foreground tabular-nums">
                  <span>Off (0×)</span>
                  <span>Normal (1×)</span>
                  <span>High (3×)</span>
                </div>
              </div>

              {people.length > 0 && (
                <div className="min-w-0 flex-1">
                  <span className="mb-1.5 block text-xs font-medium text-muted-foreground">
                    Personas ({effectiveUsers.length} of {people.length})
                  </span>
                  <div className="flex flex-wrap gap-1.5">
                    {people.map((p) => {
                      const on = effectiveUsers.includes(p.user);
                      return (
                        <button
                          key={p.user}
                          type="button"
                          aria-pressed={on}
                          onClick={() => toggleUser(p.user)}
                          className={cn(
                            "inline-flex h-9 items-center gap-2 rounded-md border px-2.5 text-sm transition-colors outline-none focus-visible:ring-2 focus-visible:ring-ring",
                            on
                              ? "border-foreground/40 bg-accent text-foreground"
                              : "border-border bg-background text-muted-foreground opacity-65 hover:opacity-100",
                          )}
                        >
                          <Portrait person={p} className="size-5" />
                          <span>{p.name}</span>
                        </button>
                      );
                    })}
                  </div>
                </div>
              )}
            </div>

            {/* Optional collapsible engine & limits drawer */}
            {showAdvanced && (
              <div className="grid gap-4 border-t pt-4 sm:grid-cols-2 lg:grid-cols-5">
                <div className="flex items-start justify-between gap-3 rounded-md border bg-background/60 p-3">
                  <div>
                    <label
                      htmlFor="opt-assist"
                      className="block text-xs font-medium text-foreground"
                    >
                      LLM assist
                    </label>
                    <p className="mt-0.5 text-[11px] leading-snug text-muted-foreground">
                      Detours and verification when stuck
                    </p>
                  </div>
                  <Switch
                    id="opt-assist"
                    checked={assist}
                    onCheckedChange={setAssist}
                  />
                </div>

                <div className="flex items-start justify-between gap-3 rounded-md border bg-background/60 p-3">
                  <div>
                    <label
                      htmlFor="opt-visual"
                      className="block text-xs font-medium text-foreground"
                    >
                      Visual fallback
                    </label>
                    <p className="mt-0.5 text-[11px] leading-snug text-muted-foreground">
                      Box grounding when UIA misses
                    </p>
                  </div>
                  <Switch
                    id="opt-visual"
                    checked={visual}
                    onCheckedChange={setVisual}
                  />
                </div>

                <div className="flex items-start justify-between gap-3 rounded-md border bg-background/60 p-3">
                  <div>
                    <label
                      htmlFor="opt-escalate"
                      className="block text-xs font-medium text-foreground"
                    >
                      Auto-escalation
                    </label>
                    <p className="mt-0.5 text-[11px] leading-snug text-muted-foreground">
                      Reset stuck apps and desktop dialogs
                    </p>
                  </div>
                  <Switch
                    id="opt-escalate"
                    checked={escalate}
                    onCheckedChange={setEscalate}
                  />
                </div>

                <div className="rounded-md border bg-background/60 p-3">
                  <label
                    htmlFor="opt-decision-cap"
                    className="mb-1.5 block text-xs font-medium text-foreground"
                  >
                    Decision cap / persona
                  </label>
                  <Input
                    id="opt-decision-cap"
                    type="number"
                    min={10}
                    max={5000}
                    step={10}
                    placeholder="Default (450)"
                    value={decisionCap}
                    onChange={(e) => setDecisionCap(e.target.value)}
                    className="h-8 tabular-nums"
                  />
                </div>

                <div className="rounded-md border bg-background/60 p-3">
                  <label
                    htmlFor="opt-llm-cap"
                    className="mb-1.5 block text-xs font-medium text-foreground"
                  >
                    LLM cap / persona
                  </label>
                  <Input
                    id="opt-llm-cap"
                    type="number"
                    min={5}
                    max={1000}
                    step={5}
                    placeholder="Default (80)"
                    value={llmCap}
                    onChange={(e) => setLlmCap(e.target.value)}
                    className="h-8 tabular-nums"
                  />
                </div>
              </div>
            )}

            {phaseActive && (
              <p className="text-xs text-muted-foreground">
                A run started outside this console is currently active. Wait for it to finish before starting a new one.
              </p>
            )}
          </div>

          {/* Footer action bar */}
          <div className="flex flex-wrap items-center justify-between gap-3 border-t bg-muted/25 px-4 py-3 sm:px-5">
            <div className="flex items-center gap-2">
              <Button
                type="button"
                variant="ghost"
                size="sm"
                aria-expanded={showAdvanced}
                onClick={() => setShowAdvanced((v) => !v)}
              >
                <SlidersHorizontal className="size-3.5" aria-hidden="true" />
                <span>Engine &amp; limits</span>
                {advancedModified && (
                  <span className="size-1.5 rounded-full bg-live" aria-label="Modified" />
                )}
                <ChevronDown
                  className={cn(
                    "size-3.5 text-muted-foreground transition-transform",
                    showAdvanced && "rotate-180",
                  )}
                  aria-hidden="true"
                />
              </Button>
              {hasLogs && (
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  onClick={() => setShowLogs((v) => !v)}
                >
                  <Terminal className="size-3.5" aria-hidden="true" />
                  {showLogs ? "Hide output" : "Output"}
                </Button>
              )}
            </div>

            <div className="flex items-center gap-2">
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={busy}
                onClick={onUnwarp}
                title="Reset all range VM clocks back to real time"
              >
                <RotateCcw className="size-3.5" aria-hidden="true" />
                Reset clocks
              </Button>
              <Button type="submit" size="sm" disabled={!canStart}>
                <Play className="size-3.5" aria-hidden="true" />
                {pending === "start"
                  ? "Starting…"
                  : warp
                    ? "Start warp"
                    : "Start live run"}
              </Button>
            </div>
          </div>
        </form>
      )}

      {(localError || ctrl.error) && (
        <p
          role="alert"
          className="mx-4 mb-4 rounded-md border border-lost/40 bg-lost/10 px-3 py-2 text-xs text-foreground sm:mx-5"
        >
          {localError ?? ctrl.error}
        </p>
      )}

      {showLogs && hasLogs && (
        <div className="border-t px-4 py-3 sm:px-5">
          <pre
            ref={logRef}
            className="max-h-64 overflow-auto rounded-md border bg-muted/60 p-3 font-mono text-xs leading-relaxed text-foreground"
          >
            {ctrl.logs.join("\n")}
          </pre>
        </div>
      )}
    </section>
  );
}

export function HeaderRunControl({ activeTab }: { activeTab: string }) {
  const control = useRunControl().data;
  if (!control?.enabled) {
    return (
      <span className="hidden text-xs text-muted-foreground sm:inline">
        Read only
      </span>
    );
  }
  if (control.active) {
    return (
      <a
        href="#/status"
        className="inline-flex items-center gap-2 rounded-md border border-border px-2.5 py-1 text-xs font-medium text-foreground hover:bg-accent"
      >
        <span className="size-2 rounded-full bg-live" aria-hidden="true" />
        <span>
          {control.stopping
            ? "Stopping run"
            : control.kind === "unwarp"
              ? "Resetting clocks"
              : control.kind === "live"
                ? "Live run active"
                : "Warp active"}
        </span>
      </a>
    );
  }
  if (activeTab === "status") {
    return null;
  }
  return (
    <Button asChild size="sm" variant="outline" className="h-7 px-2.5 text-xs">
      <a href="#/status">Start run</a>
    </Button>
  );
}
