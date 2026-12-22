import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { Play, RotateCcw, Square, Terminal, TriangleAlert } from "lucide-react";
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
  type RunMode,
  type RunPhase,
  startRun,
  stopRun,
  unwarpClocks,
  useRun,
  useRunControl,
} from "@/lib/console";
import { Portrait } from "./portraits";

const MODES: { key: RunMode; label: string; note: string }[] = [
  {
    key: "warp",
    label: "Test warp",
    note: "Jumps range clocks forward and plays future weekdays. Leaves clock-change events: never for delivery.",
  },
  {
    key: "live",
    label: "Test live",
    note: "Plays today on real clocks, once. For template and guardrail checks without a clock jump.",
  },
  {
    key: "production",
    label: "Production",
    note: "Ages the range on real clocks: plans every night and plays every day until stopped.",
  },
];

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

function modeOf(ctrl: RunControl): RunMode | "unwarp" | null {
  return ctrl.params?.mode ?? ctrl.kind;
}

function summarizeActiveRun(ctrl: RunControl): string {
  const mode = modeOf(ctrl);
  if (mode === "unwarp") return "Resetting range clocks to real time";
  const p = ctrl.params;
  if (!p) return mode === "production" ? "Production run active" : mode === "live" ? "Live run active" : "Warp run active";
  const parts: string[] = [];
  if (mode === "production") {
    parts.push(`Production · plan ${p.planAt ?? "?"}, day ${p.dayAt ?? "?"} ${p.timezone ?? ""}`.trim());
    if (p.today) parts.push("started today");
  } else if (mode === "live") {
    parts.push(p.start ? `Live run (${p.start})` : "Live run (real clocks)");
  } else {
    parts.push(p.start ? `${ctrl.hyperv ? "Simulation from" : "Warp from"} ${p.start} (${p.days ?? 1}d)` : "Warp run");
  }
  if (p.clock && mode !== "production") parts.push(p.clock);
  if (typeof p.social === "number") {
    parts.push(p.social === 0 ? "gossip off" : `gossip ${formatMultiplier(p.social)}`);
  }
  return parts.join(" · ");
}

function summarizeActiveDetail(ctrl: RunControl): string {
  if (ctrl.stopping) {
    const mode = modeOf(ctrl);
    return mode === "production"
      ? "Stopping workers and pausing the daily schedules…"
      : mode === "live" || ctrl.hyperv
        ? "Stopping workers…"
        : "Stopping workers and restoring real-time clocks…";
  }
  const p = ctrl.params;
  const bits: string[] = [];
  if (p?.users?.length) bits.push(`Personas: ${p.users.join(", ")}`);
  if (p?.assist === false) bits.push("assist off");
  if (p?.visual === true) bits.push("visual fallback on");
  if (p?.adaptive) bits.push("adaptive planning");
  if (p?.escalate === false) bits.push("escalation off");
  if (p?.decisionCap) bits.push(`decision cap ${p.decisionCap}`);
  if (p?.llmCap) bits.push(`LLM cap ${p.llmCap}`);
  if (ctrl.startedAt) bits.push(`since ${new Date(ctrl.startedAt).toLocaleString()}`);
  return bits.length > 0 ? bits.join(" · ") : "Managed by console";
}

function parseOptionalInt(raw: string): number | null {
  const t = raw.trim();
  if (!t) return null;
  const n = Number.parseInt(t, 10);
  return Number.isFinite(n) ? n : null;
}

/** A titled section; `wide` puts the title above the content instead of beside it (for tables). */
export function Group({ title, note, wide, children }: { title: string; note?: string; wide?: boolean; children: ReactNode }) {
  return (
    <fieldset className={cn("mb-10 min-w-0", !wide && "max-w-5xl")}>
      <legend className="sr-only">{title}</legend>
      <div aria-hidden="true" className="mb-4">
        <p className="text-2xl font-semibold tracking-tight font-stretch-80%">{title}</p>
        {note && <p className="mt-1 max-w-prose text-sm text-muted-foreground">{note}</p>}
      </div>
      {children}
    </fieldset>
  );
}

export function Label({ htmlFor, children }: { htmlFor?: string; children: ReactNode }) {
  const cls = "mb-1.5 block text-xs font-medium text-muted-foreground";
  return htmlFor ? (
    <label htmlFor={htmlFor} className={cls}>
      {children}
    </label>
  ) : (
    <span className={cls}>{children}</span>
  );
}

function SwitchRow({
  id,
  label,
  note,
  checked,
  onChange,
}: {
  id: string;
  label: string;
  note: string;
  checked: boolean;
  onChange: (v: boolean) => void;
}) {
  return (
    <div className="flex items-start justify-between gap-6 py-3">
      <div>
        <label htmlFor={id} className="block text-sm font-medium text-foreground">
          {label}
        </label>
        <p className="mt-0.5 text-sm leading-snug text-muted-foreground">{note}</p>
      </div>
      <Switch id={id} checked={checked} onCheckedChange={onChange} />
    </div>
  );
}

function ActiveRun({ ctrl, pending, onStop }: { ctrl: RunControl; pending: boolean; onStop: () => void }) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-4 border-y py-5">
      <div className="flex min-w-0 items-center gap-3">
        <span className="size-2 shrink-0 rounded-full bg-live" aria-hidden="true" />
        <div className="min-w-0">
          <p className="text-sm font-medium">{summarizeActiveRun(ctrl)}</p>
          <p className="text-xs text-muted-foreground">{summarizeActiveDetail(ctrl)}</p>
        </div>
      </div>
      <Button type="button" variant="destructive" size="sm" disabled={ctrl.stopping || pending} onClick={onStop}>
        <Square className="size-3" aria-hidden="true" />
        {ctrl.stopping || pending ? "Stopping…" : "Stop run"}
      </Button>
    </div>
  );
}

export function RunManager({ catalog }: { catalog: Catalog | null }) {
  const state = useRunControl();
  const ctrl = state.data;
  const runPhase: RunPhase | undefined = useRun().data?.phase;
  const people = useMemo(() => catalog?.people ?? [], [catalog]);

  const [mode, setMode] = useState<RunMode>("warp");
  const [clock, setClock] = useState<ClockPacing>("compressed");
  const [startDate, setStartDate] = useState("");
  const [days, setDays] = useState(1);
  const [planAt, setPlanAt] = useState("22:00");
  const [dayAt, setDayAt] = useState("06:30");
  const [timezone, setTimezone] = useState("Europe/Stockholm");
  const [today, setToday] = useState(false);
  const [social, setSocial] = useState(1.0);
  const [selected, setSelected] = useState<string[] | null>(null);
  const [assist, setAssist] = useState(true);
  const [visual, setVisual] = useState(true);
  const [adaptive, setAdaptive] = useState(true);
  const [escalate, setEscalate] = useState(true);
  const [decisionCap, setDecisionCap] = useState("");
  const [llmCap, setLlmCap] = useState("");
  const [armedFor, setArmedFor] = useState<string | null>(null);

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

  if (!ctrl) {
    return <p className="text-sm text-muted-foreground">Reading run control…</p>;
  }
  if (!ctrl.enabled) {
    return (
      <p className="rounded-md border px-4 py-3 text-sm text-muted-foreground">
        This console is read only. Start it with CONSOLE_RUN_CONTROL=1 or CONSOLE_RUN_SCRIPT to manage runs here.
      </p>
    );
  }

  const production = mode === "production";
  const warp = mode === "warp";
  const pacing: ClockPacing = production ? "realtime" : clock;
  const phaseActive = runPhase === "planning" || runPhase === "preparing" || runPhase === "running";
  const busy = ctrl.active || pending !== null;
  const hasLogs = (ctrl.logs?.length ?? 0) > 0;
  const canStart =
    !busy && !phaseActive && effectiveUsers.length > 0 && (!warp || Boolean(effectiveStartDate));
  const capUnit = production ? "per persona per day" : "per persona";
  // A production start is confirmed twice; any change to what it schedules disarms it.
  const armKey = JSON.stringify([mode, planAt, dayAt, timezone, today, adaptive, effectiveUsers]);
  const armed = production && armedFor === armKey;

  function toggleUser(user: string) {
    setSelected((prev) => {
      const current = prev ?? people.map((p) => p.user);
      return current.includes(user) ? current.filter((u) => u !== user) : [...current, user];
    });
  }

  async function onStart(e: React.FormEvent) {
    e.preventDefault();
    if (warp && !effectiveStartDate) return;
    if (production && !armed) {
      setArmedFor(armKey);
      return;
    }
    setLocalError(null);
    setPending("start");
    try {
      await startRun({
        mode,
        warp,
        clock: pacing,
        start: warp ? effectiveStartDate : "",
        days: warp ? days : 1,
        users: effectiveUsers,
        social,
        assist,
        visual,
        adaptive,
        escalate,
        decisionCap: parseOptionalInt(decisionCap),
        llmCap: parseOptionalInt(llmCap),
        planAt,
        dayAt,
        timezone,
        today: production && today,
      });
      toast.success(
        production
          ? `Production run started (plan ${planAt}, day ${dayAt} ${timezone})`
          : warp
            ? `${ctrl?.hyperv ? "Simulation" : "Warp"} run started (${effectiveStartDate}, ${days}d, ${pacing})`
            : `Live run started for today (${pacing}, real clocks)`,
      );
    } catch (err) {
      const msg = err instanceof Error ? err.message : "Failed to start run";
      setLocalError(msg);
      toast.error(msg);
    } finally {
      setPending(null);
      setArmedFor(null);
    }
  }

  async function onStop() {
    setLocalError(null);
    setPending("stop");
    try {
      await stopRun();
      toast(modeOf(ctrl!) === "production" ? "Stopping production run and pausing schedules" : "Stopping run");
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

  return (
    <div className="space-y-6">
      <section aria-label="Run manager">
        {ctrl.active ? (
          <ActiveRun ctrl={ctrl} pending={pending === "stop"} onStop={onStop} />
        ) : (
          <form onSubmit={onStart} className="grid items-start gap-x-16 gap-y-8 lg:grid-cols-[minmax(0,1fr)_19rem]">
            <div className="min-w-0">
            <div className="mb-10">
              <Label>Run type</Label>
              <ToggleGroup
                type="single"
                variant="outline"
                size="sm"
                spacing={0}
                value={mode}
                onValueChange={(v) => {
                  if (v === "warp" || v === "live" || v === "production") setMode(v);
                }}
                aria-label="Run type"
              >
                {MODES.map((m) => (
                  <ToggleGroupItem key={m.key} value={m.key} className="h-9 px-3">
                    {ctrl?.hyperv && m.key === "warp" ? "Simulate weekdays" : m.label}
                  </ToggleGroupItem>
                ))}
              </ToggleGroup>
              <p className="mt-2 text-xs text-muted-foreground">{ctrl?.hyperv && warp ? "Plans and runs each selected weekday without changing VM clocks. Choose compressed pacing to start immediately." : MODES.find((m) => m.key === mode)?.note}</p>
            </div>

            <Group
              title="Timing"
              note={
                production
                  ? "Production is always realtime. Schedules replace any kept from an earlier run."
                  : "Compressed plays sessions back to back; realtime waits for each item's time."
              }
            >
              <div className="flex flex-wrap items-end gap-x-6 gap-y-4">
                {warp && (
                  <>
                    <div className="w-40">
                      <Label htmlFor="run-start-date">Start date</Label>
                      <Input
                        id="run-start-date"
                        type="date"
                        value={effectiveStartDate}
                        min={ctrl.defaultStart}
                        onChange={(e) => setStartDate(e.target.value)}
                        required
                        className="h-9 tabular-nums"
                      />
                    </div>
                    <div className="w-28">
                      <Label htmlFor="run-days">Weekdays (1–7)</Label>
                      <Input
                        id="run-days"
                        type="number"
                        min={1}
                        max={7}
                        value={days}
                        onChange={(e) => setDays(Math.min(7, Math.max(1, Number(e.target.value) || 1)))}
                        className="h-9 tabular-nums"
                      />
                    </div>
                  </>
                )}
                {mode === "live" && (
                  <div>
                    <Label>Run date</Label>
                    <div className="flex h-9 items-center gap-2 rounded-md border border-dashed bg-muted/35 px-3 text-sm">
                      <span className="font-medium tabular-nums">{ctrl.today || "Today"}</span>
                      <span className="text-xs text-muted-foreground">Real VM clocks</span>
                    </div>
                  </div>
                )}
                {production && (
                  <>
                    <div className="w-32">
                      <Label htmlFor="run-plan-at">Plan next day at</Label>
                      <Input
                        id="run-plan-at"
                        type="time"
                        value={planAt}
                        onChange={(e) => setPlanAt(e.target.value)}
                        required
                        className="h-9 tabular-nums"
                      />
                    </div>
                    <div className="w-32">
                      <Label htmlFor="run-day-at">Start day at</Label>
                      <Input
                        id="run-day-at"
                        type="time"
                        value={dayAt}
                        onChange={(e) => setDayAt(e.target.value)}
                        required
                        className="h-9 tabular-nums"
                      />
                    </div>
                    <div className="w-52">
                      <Label htmlFor="run-timezone">Time zone</Label>
                      <Input
                        id="run-timezone"
                        value={timezone}
                        onChange={(e) => setTimezone(e.target.value)}
                        required
                        spellCheck={false}
                        className="h-9"
                      />
                    </div>
                    <div className="flex h-9 items-center gap-2">
                      <Switch id="run-today" checked={today} onCheckedChange={setToday} />
                      <label htmlFor="run-today" className="text-sm">
                        Also plan and play today
                      </label>
                    </div>
                  </>
                )}
                <div>
                  <Label>Pacing</Label>
                  <ToggleGroup
                    type="single"
                    variant="outline"
                    size="sm"
                    spacing={0}
                    value={pacing}
                    disabled={production}
                    onValueChange={(v) => {
                      if (v === "compressed" || v === "realtime") setClock(v);
                    }}
                    aria-label="Pacing"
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
            </Group>

            <Group title="Personas" note={`${effectiveUsers.length} of ${people.length} selected`}>
              <div className="mb-2 -ml-2.5 flex gap-1">
                <Button type="button" variant="ghost" size="sm" onClick={() => setSelected(null)}>
                  All
                </Button>
                <Button type="button" variant="ghost" size="sm" onClick={() => setSelected([])}>
                  None
                </Button>
              </div>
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
                          ? "border-primary/50 bg-primary/10 text-foreground"
                          : "border-border bg-background text-muted-foreground hover:text-foreground",
                      )}
                    >
                      <Portrait person={p} className="size-6" />
                      <span>{p.name}</span>
                    </button>
                  );
                })}
              </div>
            </Group>

            <Group title="Behaviour" note="How much the personas talk to each other, and which helpers they get.">
              <div className="grid gap-6">
                <div>
                  <div className="mb-2 flex items-baseline justify-between gap-2">
                    <label htmlFor="gossip-slider" className="text-xs font-medium text-muted-foreground">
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
                  <div className="relative mt-1.5 flex justify-between text-[11px] text-muted-foreground tabular-nums">
                    <span>Off (0×)</span>
                    <span className="absolute inset-x-2">
                      <span className="absolute left-1/3 -translate-x-1/2 whitespace-nowrap">Normal (1×)</span>
                    </span>
                    <span>High (3×)</span>
                  </div>
                </div>
                <div className="divide-y border-y">
                  <SwitchRow
                    id="opt-assist"
                    label="LLM assist"
                    note="Detours and verification when stuck"
                    checked={assist}
                    onChange={setAssist}
                  />
                  <SwitchRow
                    id="opt-visual"
                    label="Visual fallback"
                    note="Box grounding when UIA misses"
                    checked={visual}
                    onChange={setVisual}
                  />
                  <SwitchRow
                    id="opt-adaptive"
                    label="Adaptive planning"
                    note="Adjust upcoming tasks as requests arrive"
                    checked={adaptive}
                    onChange={setAdaptive}
                  />
                  <SwitchRow
                    id="opt-escalate"
                    label="Auto-escalation"
                    note="Reset stuck apps and desktop dialogs"
                    checked={escalate}
                    onChange={setEscalate}
                  />
                </div>
              </div>
            </Group>

            <Group
              title="Limits"
              note={
                production
                  ? "Daily caps per persona. Production has no run-wide total, since it has no last day."
                  : "Caps per persona; the run-wide total is these times personas and days."
              }
            >
              <div className="flex flex-wrap gap-4">
                <div className="w-48">
                  <Label htmlFor="opt-decision-cap">Decision calls {capUnit}</Label>
                  <Input
                    id="opt-decision-cap"
                    type="number"
                    min={10}
                    max={5000}
                    step={10}
                    placeholder={ctrl.hyperv ? "Default (180)" : "Default (450)"}
                    value={decisionCap}
                    onChange={(e) => setDecisionCap(e.target.value)}
                    className="h-9 tabular-nums"
                  />
                </div>
                <div className="w-48">
                  <Label htmlFor="opt-llm-cap">LLM calls {capUnit}</Label>
                  <Input
                    id="opt-llm-cap"
                    type="number"
                    min={5}
                    max={1000}
                    step={ctrl.hyperv ? 1 : 5}
                    placeholder={ctrl.hyperv ? "Default (18)" : "Default (80)"}
                    value={llmCap}
                    onChange={(e) => setLlmCap(e.target.value)}
                    className="h-9 tabular-nums"
                  />
                </div>
              </div>
            </Group>

            </div>
            <aside aria-label="Run summary" className="rounded-xl bg-muted p-6 lg:sticky lg:top-20">
              <h2 className="text-2xl font-semibold tracking-tight font-stretch-80%">This run</h2>
              <dl className="mt-4 space-y-3 text-sm">
                {(
                  [
                    ["When", warp ? `${effectiveStartDate || "No date"}, ${days} ${days === 1 ? "weekday" : "weekdays"}` : production ? `Every day, ${dayAt} ${timezone}` : `Today, ${ctrl.today}`],
                    ["Pacing", pacing],
                    ["Who", effectiveUsers.length ? people.filter((p) => effectiveUsers.includes(p.user)).map((p) => p.name).join(", ") : "Nobody selected"],
                    ["Social", `${socialLabel(social)}, ${formatMultiplier(social)}`],
                    ["Helpers", [assist && "LLM assist", visual && "visual fallback", adaptive && "adaptive planning", escalate && "auto-escalation"].filter(Boolean).join(", ") || "None"],
                  ] as const
                ).map(([term, value]) => (
                  <div key={term}>
                    <dt className="text-muted-foreground">{term}</dt>
                    <dd className="font-medium tabular-nums first-letter:uppercase">{value}</dd>
                  </div>
                ))}
              </dl>
            {(phaseActive || armed) && (
              <div className="mt-5 space-y-2">
                {phaseActive && (
                  <p className="text-xs text-muted-foreground">
                    A run started outside this console is active. Wait for it to finish before starting a new one.
                  </p>
                )}
                {armed && (
                  <p role="alert" className="flex items-start gap-2 text-sm">
                    <TriangleAlert className="mt-0.5 size-4 shrink-0 text-stale" aria-hidden="true" />
                    Production keeps planning and playing every day for {effectiveUsers.join(", ")} until you stop
                    it. Stopping pauses the schedules. Press the button again to start.
                  </p>
                )}
              </div>
            )}

            <div className="mt-5 flex flex-col gap-2">
              {!ctrl?.hyperv && <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={busy}
                onClick={onUnwarp}
                title="Reset all range VM clocks back to real time"
              >
                <RotateCcw className="size-3.5" aria-hidden="true" />
                Reset clocks
              </Button>}
              <Button type="submit" size="lg" className="h-11 text-base" disabled={!canStart} variant={armed ? "destructive" : "default"}>
                <Play className="size-3.5" aria-hidden="true" />
                {pending === "start"
                  ? "Starting…"
                  : production
                    ? armed
                      ? "Confirm production start"
                      : "Start production run"
                    : warp
                      ? ctrl.hyperv ? "Start simulation" : "Start warp"
                      : "Start live run"}
              </Button>
            </div>
            </aside>
          </form>
        )}

        {(localError || ctrl.error) && (
          <p
            role="alert"
            className="mt-4 rounded-md border border-lost/40 bg-lost/10 px-3 py-2 text-xs text-foreground"
          >
            {localError ?? ctrl.error}
          </p>
        )}
      </section>

      {hasLogs && (
        <section aria-label="Runner output">
          <div className="flex items-center justify-between gap-3 pb-2">
            <p className="text-sm font-medium">Runner output</p>
            <Button type="button" variant="ghost" size="sm" onClick={() => setShowLogs((v) => !v)}>
              <Terminal className="size-3.5" aria-hidden="true" />
              {showLogs ? "Hide" : "Show"}
            </Button>
          </div>
          {showLogs && (
            <pre
              ref={logRef}
              className="max-h-96 overflow-auto rounded-md border bg-muted/60 p-3 font-mono text-xs leading-relaxed text-foreground"
            >
              {ctrl.logs.join("\n")}
            </pre>
          )}
        </section>
      )}
    </div>
  );
}

export function HeaderRunControl({ activeTab }: { activeTab: string }) {
  const control = useRunControl().data;
  if (!control?.enabled) {
    return <span className="hidden text-xs text-muted-foreground sm:inline">Read only</span>;
  }
  if (control.active) {
    const mode = modeOf(control);
    return (
      <a
        href="#/runs"
        className="inline-flex items-center gap-2 rounded-md border border-border px-2.5 py-1 text-xs font-medium text-foreground hover:bg-accent"
      >
        <span className="size-2 rounded-full bg-live" aria-hidden="true" />
        <span>
          {control.stopping
            ? "Stopping run"
            : mode === "unwarp"
              ? "Resetting clocks"
              : mode === "production"
                ? "Production active"
                : mode === "live"
                  ? "Live run active"
                  : control.hyperv ? "Simulation active" : "Warp active"}
        </span>
      </a>
    );
  }
  if (activeTab === "runs") {
    return null;
  }
  return (
    <Button asChild size="sm" variant="outline" className="h-7 px-2.5 text-xs">
      <a href="#/runs">Start run</a>
    </Button>
  );
}
