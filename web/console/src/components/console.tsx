import { useEffect, useRef, useState, type ReactNode } from "react";
import { AnimatePresence, MotionConfig, motion } from "motion/react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Toaster } from "@/components/ui/sonner";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { cn } from "@/lib/utils";
import LiveMonitor from "@/App";
import { CompanyLogo, LogoButton, Portrait, PortraitButton, PortraitStatus } from "./portraits";
import { ThemeButton } from "./theme";
import { MastheadSlot } from "@/lib/masthead";
import { Masthead } from "./masthead";
import { ProgressBar } from "./progress-bar";
import { Tasks } from "./tasks";
import { Companies } from "./companies";
import { Infra } from "./infra";
import { HeaderRunControl, RunManager } from "./run-controls";
import {
  type Catalog,
  type Daybook,
  type Person,
  type RangeOps,
  activityName,
  currentRun,
  dayLink,
  humanize,
  itemRecord,
  latestDay,
  personLink,
  personaStatus,
  useCatalog,
  useDaybook,
  useRun,
} from "@/lib/console";
import { type Polled, useInteractions, useNow } from "@/lib/feeds";

function useRoute() {
  const read = () => {
    try {
      return window.location.hash.slice(2).split("/").map(decodeURIComponent);
    } catch {
      return ["invalid"];
    }
  };
  const [route, setRoute] = useState(read);
  useEffect(() => {
    const on = () => setRoute(read());
    window.addEventListener("hashchange", on);
    return () => window.removeEventListener("hashchange", on);
  }, []);
  return route;
}

export function SourceNote({ state }: { state: Polled<unknown> }) {
  if (state.status === "ok") return null;
  // Loading runs along the top edge, so nothing moves when the data arrives.
  if (state.status === "loading")
    return (
      <div role="status" className="pointer-events-none fixed inset-x-0 top-0 z-50 h-0.5 overflow-hidden">
        <span className="sr-only">Reading range records…</span>
        <motion.div
          className="h-full w-1/3 rounded-full bg-primary"
          animate={{ x: ["-100%", "300%"] }}
          transition={{ duration: 1.3, repeat: Infinity, ease: "easeInOut" }}
        />
      </div>
    );
  return (
    <p
      role="status"
      className="mb-4 rounded-md border border-stale/40 bg-stale/10 px-3 py-2 text-sm text-foreground"
    >
      {`${state.status === "stale" ? `Showing records from ${new Date(state.at!).toLocaleTimeString()}. ` : "Records unavailable. "}${state.error}. Retrying automatically.`}
    </p>
  );
}

export function PageHeading({
  title,
  children,
}: {
  title: ReactNode;
  children?: ReactNode;
}) {
  return <Masthead title={title}>{children}</Masthead>;
}

function Section({
  title,
  action,
  children,
}: {
  title: string;
  action?: ReactNode;
  children: ReactNode;
}) {
  return (
    <section>
      <div className="mb-5 flex items-baseline justify-between gap-4">
        <h2 className="text-2xl font-semibold tracking-tight font-stretch-80%">{title}</h2>
        {action}
      </div>
      {children}
    </section>
  );
}

function rise(i: number) {
  return {
    initial: { opacity: 0, y: 6 },
    animate: { opacity: 1, y: 0 },
    transition: {
      delay: Math.min(i, 16) * 0.025,
      duration: 0.22,
      ease: "easeOut" as const,
    },
  };
}

const TABS = [
  { key: "overview", label: "Overview" },
  { key: "status", label: "Status" },
  { key: "runs", label: "Runs" },
  { key: "companies", label: "Companies" },
  { key: "company", label: "Company" },
  { key: "people", label: "People" },
  { key: "daybook", label: "Daybook" },
  { key: "tasks", label: "Tasks" },
  { key: "infra", label: "Infra" },
];

export default function Console() {
  const route = useRoute();
  const state = useCatalog();
  const catalog = state.data;
  const view = route[0] || "overview";
  const active = view === "vm" ? "overview" : view;
  const pageKey = active === "people" || active === "companies" ? `${active}/${route[1] ?? ""}` : active;
  const [slot, setSlot] = useState<HTMLElement | null>(null);
  const nav = useRef<HTMLElement>(null);
  useEffect(() => {
    // On narrow screens the tabs scroll sideways: keep the open one in sight.
    const tab = nav.current?.querySelector<HTMLElement>("[aria-current=page]");
    if (nav.current && tab)
      nav.current.scrollLeft = tab.offsetLeft - (nav.current.clientWidth - tab.offsetWidth) / 2;
  }, [active]);
  return (
    <MotionConfig reducedMotion="user">
      <MastheadSlot value={slot}>
      <div className="flex min-h-svh flex-col">
        <a
          href="#content"
          className="sr-only z-50 rounded-md bg-primary px-3 py-2 text-primary-foreground focus:not-sr-only focus:fixed focus:top-2 focus:left-2"
          onClick={(e) => {
            e.preventDefault();
            document.getElementById("content")?.focus();
          }}
        >
          Skip to content
        </a>
        <header
          className="sticky top-0 z-40 flex flex-wrap items-stretch gap-x-6 band border-b px-4 sm:px-6 lg:h-13 lg:flex-nowrap"
          aria-label="Console"
        >
          <a
            className="flex h-12 items-center gap-2 font-semibold lg:h-auto"
            href="#/overview"
          >
            <svg
              className="size-5 text-primary"
              viewBox="0 0 40 40"
              fill="none"
              aria-hidden="true"
            >
              <path
                d="M5 7h20v15H5zM15 17h20v16H15z"
                stroke="currentColor"
                strokeWidth="2.5"
              />
              <path
                d="M5 12h20M15 22h20"
                stroke="currentColor"
                strokeWidth="2"
              />
            </svg>
            <span>Ludius</span>
          </a>
          <nav
            ref={nav}
            aria-label="Main navigation"
            className="relative -mx-2 flex h-10 items-stretch gap-1 overflow-x-auto max-lg:order-last max-lg:w-[calc(100%+1rem)] lg:mx-0 lg:h-auto overflow-y-hidden [scrollbar-width:none]"
          >
            {TABS.map(({ key, label }) => (
              <a
                key={key}
                href={`#/${key}`}
                aria-current={active === key ? "page" : undefined}
                className={cn(
                  "relative flex shrink-0 items-center px-2 text-sm transition-colors font-medium outline-none focus-visible:ring-2 focus-visible:ring-ring",
                  active === key
                    ? "text-foreground"
                    : "text-muted-foreground hover:text-foreground",
                )}
              >
                {label}
                {active === key && (
                  <motion.span
                    layoutId="tab-underline"
                    className="absolute inset-x-2 bottom-0 h-0.5 rounded-full bg-primary"
                    transition={{ type: "spring", stiffness: 500, damping: 40 }}
                  />
                )}
              </a>
            ))}
          </nav>
          <div className="ml-auto flex items-center gap-3">
            <HeaderRunControl activeTab={active} />
            <ThemeButton />
          </div>
        </header>
        <div className="band px-4 sm:px-6">
          <div
            ref={setSlot}
            className={cn("mx-auto min-h-28 w-full", active !== "overview" && "max-w-7xl")}
          />
        </div>
        <main
          id="content"
          tabIndex={-1}
          className="flex-1 px-4 py-8 outline-none sm:px-6 sm:py-10"
        >
          <div
            className={cn(
              "mx-auto w-full",
              active !== "overview" && "max-w-7xl",
            )}
          >
            <SourceNote state={state} />
            <AnimatePresence mode="wait" initial={false}>
              <motion.div
                key={pageKey}
                initial={{ opacity: 0, y: 8 }}
                animate={{ opacity: 1, y: 0 }}
                exit={{ opacity: 0, y: -4 }}
                transition={{ duration: 0.18, ease: "easeOut" }}
              >
                {view === "overview" || view === "vm" ? (
                  <LiveMonitor catalog={catalog} />
                ) : view === "status" ? (
                  <Status catalog={catalog} />
                ) : view === "runs" ? (
                  <>
                    <Masthead title="Runs">
                      Start one run at a time. Follow planning and progress on{" "}
                      <a className="link" href="#/status">
                        Status
                      </a>
                      .
                    </Masthead>
                    <RunManager catalog={catalog} />
                  </>
                ) : view === "companies" ? (
                  <Companies catalog={catalog} slug={route[1]} />
                ) : view === "company" ? (
                  <Company catalog={catalog} />
                ) : view === "people" ? (
                  <People catalog={catalog} user={route[1]} />
                ) : view === "tasks" ? (
                  <Tasks />
                ) : view === "infra" ? (
                  <>
                    <Masthead title="Infra">The host, its desktops and the range's add-ons.</Masthead>
                    <Infra />
                  </>
                ) : view === "daybook" ? (
                  <DaybookPicker
                    catalog={catalog}
                    date={route[1]}
                    user={route[2]}
                  />
                ) : (
                  <p>
                    Page not found.{" "}
                    <a className="link" href="#/overview">
                      Return to Overview
                    </a>
                    .
                  </p>
                )}
              </motion.div>
            </AnimatePresence>
          </div>
        </main>
        <footer className="border-t px-4 py-3 text-xs text-muted-foreground sm:px-6">
          <div
            className={cn(
              "mx-auto w-full",
              active !== "overview" && "max-w-7xl",
            )}
          >
            Ludius / {catalog?.company?.company ?? "Training range"}
          </div>
        </footer>
        <Toaster position="bottom-right" />
      </div>
      </MastheadSlot>
    </MotionConfig>
  );
}

const STEPS = [
  { key: "planning", label: "Planning", note: "Writing the day's plans" },
  { key: "preparing", label: "Preparing", note: "Starting persona desktops" },
  { key: "running", label: "Running", note: "Personas working through the day" },
] as const;
const ENDED: Record<string, string> = {
  finished: "The run finished.",
  stopped: "The run was stopped.",
  failed: "The run failed.",
};

const STAGE_PROGRESS: Record<string, number> = {
  clock: 8,
  queued: 12,
  world: 22,
  requests: 38,
  inbox: 54,
  slots: 68,
  draft: 84,
  repair: 92,
  checking: 65,
  planned: 100,
  stagger: 25,
  starting: 50,
  connecting: 75,
  ready: 100,
};

function fmtElapsed(ms: number): string {
  const s = Math.max(0, Math.round(ms / 1000));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  const rem = s % 60;
  return rem ? `${m}m ${rem}s` : `${m}m`;
}

function Status({ catalog }: { catalog: Catalog | null }) {
  const state = useRun();
  const now = useNow(1000);
  const run = state.data;
  const names = new Map(catalog?.people?.map((p) => [p.user, p]) ?? []);
  const step = STEPS.findIndex((s) => s.key === run?.phase);
  const logical =
    run?.clock && state.at !== null
      ? new Date(run.clock.ms + (now - state.at) + run.clock.offset * 60_000)
      : null;
  if (!run) return <PageHeading title="Status" />;
  if (run.phase === "none")
    return (
      <div className="space-y-8">
        <PageHeading title="Status">
          No run is active. Start one from{" "}
          <a className="link" href="#/runs">
            Runs
          </a>{" "}
          or from the CLI with ludius range warp.
        </PageHeading>
        {run.ops && <Ops ops={run.ops} />}
      </div>
    );
  return (
    <div className="space-y-10">
      <Masthead
        title={step >= 0 ? STEPS[step].label : <span className="inline-block first-letter:uppercase">{humanize(run.phase)}</span>}
        actions={
          logical && (
          <div className="sm:text-right">
            <p className="text-sm text-muted-foreground">Range clock</p>
            <p className="font-mono text-5xl leading-tight font-semibold tabular-nums">
              {logical.toISOString().slice(11, 16)}
              <motion.span
                key={logical.getUTCSeconds()}
                initial={{ opacity: 0.3 }}
                animate={{ opacity: 1 }}
                className="text-muted-foreground"
              >
                :{logical.toISOString().slice(17, 19)}
              </motion.span>
            </p>
            <p className="text-xs text-muted-foreground tabular-nums">
              {logical.toISOString().slice(0, 10)}
            </p>
          </div>
        )
        }
        below={
          step >= 0 && (
            <ol className="mt-8 grid gap-y-4 sm:grid-cols-3">
              {STEPS.map((s, i) => (
                <li key={s.key} aria-current={i === step ? "step" : undefined} className="relative pr-6 max-sm:pl-6 sm:pt-6">
                  <span aria-hidden="true" className="absolute bg-border max-sm:top-2 max-sm:-bottom-6 max-sm:left-1.5 max-sm:w-px sm:inset-x-0 sm:top-1.5 sm:h-px" />
                  {i < step && (
                    <motion.span
                      aria-hidden="true"
                      className="absolute inset-x-0 top-1.5 h-px origin-left bg-primary max-sm:hidden"
                      initial={{ scaleX: 0 }}
                      animate={{ scaleX: 1 }}
                      transition={{ delay: i * 0.15, duration: 0.4, ease: "easeOut" }}
                    />
                  )}
                  <span className="absolute left-0 flex size-3 max-sm:top-1 sm:top-0" aria-hidden="true">
                    {i === step && (
                      <motion.span
                        className="absolute inset-0 rounded-full bg-primary"
                        animate={{ scale: [1, 2.4], opacity: [0.6, 0] }}
                        transition={{ duration: 1.6, repeat: Infinity }}
                      />
                    )}
                    <span className={cn("relative size-3 rounded-full border", i <= step ? "border-primary bg-primary" : "border-input bg-background")} />
                  </span>
                  <p className={cn("text-sm font-semibold", i > step && "text-muted-foreground")}>{s.label}</p>
                  <p className="mt-0.5 text-sm text-muted-foreground tabular-nums">
                    {s.key === "planning" && run.phase === "planning"
                  ? `${run.plans ?? 0} of ${names.size || "?"} plans written${run.phaseAgeMs ? ` · ${fmtElapsed(run.phaseAgeMs + Math.max(0, now - (state.at ?? now)))}` : ""}`
                  : s.key === "preparing" && run.phase === "preparing"
                    ? `${run.personas?.find((p) => p.detail)?.detail || s.note}${run.phaseAgeMs ? ` · ${fmtElapsed(run.phaseAgeMs + Math.max(0, now - (state.at ?? now)))}` : ""}`
                    : s.note}
                  </p>
                </li>
              ))}
            </ol>
          )
        }
      >
        Simulated day {run.day}
        {run.date && ` · ${run.date}`}
      </Masthead>
      {step < 0 && (
        <p
          role="status"
          className={cn(
            "text-lg",
            run.phase === "failed" && "rounded-md border border-lost/40 bg-lost/10 px-4 py-3 text-base",
          )}
        >
          {run.phase === "finished" && run.plans
            ? `${run.plans} ${run.plans === 1 ? "plan" : "plans"} written · ${run.personas?.reduce((sum, p) => sum + p.done, 0) ?? 0} items completed`
            : ENDED[run.phase]}
          {run.phase === "failed" && run.error && (
            <span className="mt-1 block font-mono text-xs break-words">
              {run.error}
            </span>
          )}
        </p>
      )}
      {!!run.unplanned?.length && (
        <p className="text-sm text-stale">
          No plan for{" "}
          {run.unplanned.map((u) => names.get(u)?.name ?? u).join(", ")}.
        </p>
      )}
      {!!run.personas?.length && (
        <Section title="Personas">
          <ul className="divide-y border-y">
            {run.personas.map((p, i) => (
              <motion.li
                key={p.user}
                {...rise(i)}
                className="flex items-center gap-4 py-4"
              >
                <Portrait
                  person={names.get(p.user) ?? { user: p.user, name: p.user }}
                  className="size-12"
                />
                <div className="grid min-w-0 flex-1 items-center gap-x-8 gap-y-2 md:grid-cols-[14rem_1fr_9rem]">
                  <div className="min-w-0">
                    <p className="truncate font-medium">{names.get(p.user)?.name ?? p.user}</p>
                    <p className="truncate text-sm text-muted-foreground">{names.get(p.user)?.role}</p>
                  </div>
                  <div className="min-w-0">
                    <ProgressBar
                      value={p.items ? (p.done / p.items) * 100 : p.stage ? (STAGE_PROGRESS[p.stage] ?? 15) : 0}
                      tone={["failed", "blocked", "unplanned"].includes(p.status) ? "bg-lost" : undefined}
                    />
                    {p.detail && p.detail !== personaStatus(p, run.phase) && (
                      <p className="mt-1.5 text-xs break-words text-muted-foreground tabular-nums">
                        {p.detail}
                        {p.stageAgeMs !== undefined && p.stage !== "planned" && p.stage !== "ready" && (
                          <span> · {fmtElapsed(p.stageAgeMs + Math.max(0, now - (state.at ?? now)))}</span>
                        )}
                      </p>
                    )}
                  </div>
                  <p className="flex items-baseline gap-3 text-sm md:justify-end">
                    <span className="text-muted-foreground">{personaStatus(p, run.phase)}</span>
                    {p.items > 0 && <span className="font-semibold tabular-nums">{p.done} / {p.items}</span>}
                  </p>
                </div>
              </motion.li>
            ))}
          </ul>
        </Section>
      )}
      {run.ops && <Ops ops={run.ops} />}
      <p className="text-xs text-muted-foreground tabular-nums">
        Last journal entry {fmtElapsed((run.ageMs ?? 0) + Math.max(0, now - (state.at ?? now)))} ago.
      </p>
    </div>
  );
}

const OPS = {
  preflight: { title: "Pre-flight", ok: "Ready: snapshots taken, the warp can start." },
  rollback: { title: "Rollback", ok: "The range is back at its pre-warp snapshot, and the snapshot is dropped." },
} as const;

/** The last pre-flight or rollback (infra/box/range-ops.sh), one row per step in run order. */
function Ops({ ops }: { ops: RangeOps }) {
  const o = OPS[ops.kind] ?? OPS.preflight;
  const at = ops.at ? new Date(ops.at).toLocaleString([], { dateStyle: "medium", timeStyle: "short" }) : null;
  return (
    <Section title={o.title}>
      <p className={cn("mb-4 text-sm", ops.status === "failed" ? "text-lost" : "text-muted-foreground")}>
        {ops.status === "ok" ? o.ok : ops.status === "failed" ? "Stopped at a failed step; fix it and run it again." : "In progress."}
        {at && ` Started ${at}`}
        {ops.summary && ` for ${ops.summary}`}.
      </p>
      <ol className="divide-y border-y text-sm">
        {ops.steps.map((s) => (
          <li key={s.step} className="grid grid-cols-[1.25rem_10rem_1fr] items-baseline gap-3 py-2.5">
            <span
              aria-label={s.status}
              className={cn(
                "size-2.5 self-center rounded-full",
                s.status === "ok" && "bg-primary",
                s.status === "failed" && "bg-lost",
                s.status === "running" && "animate-pulse border border-primary motion-reduce:animate-none",
              )}
            />
            <span className="truncate font-medium">{s.step}</span>
            <span className={cn("min-w-0 break-words text-muted-foreground", s.status === "failed" && "text-lost")}>
              {s.detail || (s.status === "running" ? "Running" : "")}
            </span>
          </li>
        ))}
      </ol>
    </Section>
  );
}

function Timeline({ entries }: { entries: { date: string; what: string }[] }) {
  return (
    <ol className="gap-12 text-sm md:columns-2">
      {entries.map((e, i) => (
        <motion.li
          key={i}
          {...rise(i)}
          className="grid break-inside-avoid grid-cols-[6.5rem_1fr] gap-3 border-b py-2.5"
        >
          <time className="text-muted-foreground tabular-nums">{e.date}</time>
          <p>{e.what}</p>
        </motion.li>
      ))}
    </ol>
  );
}

function Company({ catalog }: { catalog: Catalog | null }) {
  const company = catalog?.company;
  if (!company)
    return (
      <PageHeading title="Company">
        The company narrative is not available. Configure the console to use the
        controller’s runs directory.
      </PageHeading>
    );
  return (
    <div className="space-y-12">
      <Masthead title={company.company} media={<CompanyLogo className="size-16 shrink-0 object-contain" />} actions={<LogoButton />}>
        {company.city}
        {company.revised && ` · Story revised ${company.revised}`}
      </Masthead>
      <div className="grid gap-x-20 gap-y-10 lg:grid-cols-[minmax(0,3fr)_minmax(0,2fr)] lg:items-start">
        <div>
          <p className="max-w-prose text-xl leading-relaxed text-pretty">{company.summary}</p>
          <div className="mt-4 empty:hidden">
            <PortraitStatus />
          </div>
        </div>
        <section>
          <h2 className="mb-3 text-2xl font-semibold tracking-tight font-stretch-80%">Projects</h2>
          <ul className="divide-y text-sm">
            {company.projects.map((project, i) => (
              <motion.li
                key={project}
                {...rise(i)}
                className="py-2 first:pt-0 last:pb-0"
              >
                {project}
              </motion.li>
            ))}
          </ul>
        </section>
      </div>
      <Section title="Company calendar">
        <Timeline entries={company.events} />
      </Section>
      <Section
        title="Organisation"
        action={
          <a className="link text-sm" href="#/people">
            Explore persona traits
          </a>
        }
      >
        <Organization people={company.people} />
      </Section>
      {company.history.length > 0 && (
        <Section title="How the story has changed">
          <Timeline entries={company.history} />
        </Section>
      )}
    </div>
  );
}

function Organization({ people }: { people: Person[] }) {
  function branch(person: Person, ancestors: string[] = []) {
    const reports = people.filter(
      (p) => p.manager === person.user && !ancestors.includes(p.user),
    );
    return (
      <li key={person.user}>
        <div className="flex items-center gap-3 py-1.5">
          <Portrait person={person} />
          <div className="min-w-0 text-sm">
            <a className="link" href={personLink(person.user)}>
              {person.name}
            </a>
            <p className="text-muted-foreground">
              {person.role} / {person.department}
              <span className="text-xs">
                {" / "}
                {reports.length
                  ? `Manager (${reports.length} direct ${reports.length === 1 ? "report" : "reports"})`
                  : "No direct reports"}
              </span>
            </p>
          </div>
        </div>
        {reports.length > 0 && (
          <ul
            className={
              ancestors.length === 0
                ? "mt-3 grid items-start gap-x-10 gap-y-4 md:grid-cols-2 xl:grid-cols-3"
                : "ml-4 border-l pl-5"
            }
          >
            {reports.map((p) => branch(p, [...ancestors, person.user]))}
          </ul>
        )}
      </li>
    );
  }
  const roots = people.filter(
    (p) => !p.manager || !people.some((manager) => manager.user === p.manager),
  );
  return <ul>{roots.map((p) => branch(p))}</ul>;
}

function ProfileHeader({
  person,
}: {
  person: Pick<Person, "user" | "name" | "role" | "department">;
}) {
  return (
    <>
      <Masthead
        title={person.name}
        media={<Portrait person={person} className="size-20" />}
        actions={
          <div className="flex gap-2">
            <Button asChild variant="outline" size="sm">
              <a href="#/people">All people</a>
            </Button>
            <PortraitButton person={person} />
          </div>
        }
      >
        {person.role} · {person.department}
      </Masthead>
      <div className="mb-6 empty:hidden">
        <PortraitStatus />
      </div>
    </>
  );
}

function Fact({ term, children }: { term: string; children: ReactNode }) {
  return (
    <div className="grid grid-cols-[8rem_1fr] gap-3 py-2.5">
      <dt className="text-muted-foreground">{term}</dt>
      <dd className="tabular-nums">{children}</dd>
    </div>
  );
}

function People({ catalog, user }: { catalog: Catalog | null; user?: string }) {
  const [search, setSearch] = useState("");
  const people = catalog?.people;
  const selected = people?.find((p) => p.user === user);
  const colleague = catalog?.company?.people.find((p) => p.user === user);
  const manager = catalog?.company?.people.find(
    (p) => p.user === (colleague?.manager ?? selected?.manager),
  );
  const typingMs = Number(selected?.typing_mean_ms);
  const matches = (p: Person) =>
    `${p.name} ${p.role} ${p.department}`
      .toLowerCase()
      .includes(search.toLowerCase());
  if (user && !selected)
    return (
      <section>
        {colleague ? (
          <ProfileHeader person={colleague} />
        ) : (
          <PageHeading title="Profile unavailable" />
        )}
        <p className="text-sm">
          {colleague
            ? "This colleague appears in the narrative and has no active persona profile."
            : "No persona profile was found for this account."}
        </p>
        {!colleague && (
          <a className="link mt-2 inline-block text-sm" href="#/people">
            All people
          </a>
        )}
      </section>
    );
  if (selected) {
    const latest = catalog && latestDay(catalog, selected.user);
    return (
      <section>
        <ProfileHeader person={selected} />
        <div className="grid items-start gap-x-20 gap-y-10 lg:grid-cols-[3fr_2fr]">
          <section>
            <h2 className="mb-4 text-2xl font-semibold tracking-tight font-stretch-80%">Style & habits</h2>
            <div className="space-y-8">
              <p className="max-w-prose text-xl leading-relaxed text-pretty">
                {selected.style || "No style recorded."}
              </p>
              <div>
                <h3 className="mb-1 text-sm font-semibold">
                  Role-appropriate signal
                </h3>
                <p className="text-sm">
                  {selected.risk_profile?.map(humanize).join(", ") ||
                    "No signal-like activities configured."}
                </p>
              </div>
            </div>
          </section>
          <section>
            <h2 className="mb-4 text-2xl font-semibold tracking-tight font-stretch-80%">At their desk</h2>
            <div>
              <dl className="divide-y border-y text-sm">
                <Fact term="Account">{selected.user}</Fact>
                <Fact term="Usual hours">
                  {selected.hours?.join("–") ?? "Not recorded"}
                </Fact>
                <Fact term="Time zone">{selected.tz ?? "Not recorded"}</Fact>
                <Fact term="Typing pace">
                  {Number.isFinite(typingMs) && typingMs > 0
                    ? `${Math.round(60000 / (typingMs * 5))} WPM`
                    : "Not recorded"}
                </Fact>
                <Fact term="Thinking pause">
                  {selected.think_mean_s
                    ? `${selected.think_mean_s} s on average`
                    : "Not recorded"}
                </Fact>
                <Fact term="Manager">
                  {manager ? (
                    <a className="link" href={personLink(manager.user)}>
                      {manager.name}
                    </a>
                  ) : (
                    "Not recorded"
                  )}
                </Fact>
              </dl>
              {latest && (
                <Button asChild size="sm" className="mt-5">
                  <a href={dayLink(latest, selected.user)}>
                    Read their latest day
                  </a>
                </Button>
              )}
            </div>
          </section>
        </div>
      </section>
    );
  }
  return (
    <section>
      <Masthead
        title="People"
        actions={
          <label className="w-full max-w-xs">
            <span className="sr-only">Find a person</span>
            <Input
              type="search"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder="Find by name, role or department"
              className="h-9"
            />
          </label>
        }
      >
        {people && `${people.length} active personas`}
      </Masthead>
      {!people ? (
        <p className="text-sm">Persona profiles are unavailable.</p>
      ) : (
        <div className="divide-y border-y">
          <AnimatePresence mode="popLayout" initial={false}>
            {people.filter(matches).map((person, i) => (
              <motion.a
                key={person.user}
                layout
                {...rise(i)}
                exit={{ opacity: 0, transition: { duration: 0.12 } }}
                href={personLink(person.user)}
                className="group flex items-center gap-5 py-4 outline-none focus-visible:ring-2 focus-visible:ring-ring"
              >
                <Portrait person={person} className="size-16" />
                <div className="grid min-w-0 flex-1 items-baseline gap-x-8 md:grid-cols-[1.4fr_1.4fr_1fr_auto]">
                  <h2 className="truncate text-2xl font-semibold tracking-tight font-stretch-80% group-hover:text-primary">
                    {person.name}
                  </h2>
                  <p className="truncate">{person.role}</p>
                  <p className="truncate text-muted-foreground">{person.department}</p>
                  <p className="text-muted-foreground tabular-nums">{person.hours?.join("–")}</p>
                </div>
              </motion.a>
            ))}
          </AnimatePresence>
        </div>
      )}
      {people && !people.some(matches) && (
        <p className="text-sm">No people match this search.</p>
      )}
    </section>
  );
}

function DaybookPicker({
  catalog,
  date,
  user,
}: {
  catalog: Catalog | null;
  date?: string;
  user?: string;
}) {
  const dates = [...new Set(catalog?.index.map((i) => i.date) ?? [])]
    .sort()
    .reverse();
  const selectedDate = date ?? dates[0];
  const users = [
    ...new Set(
      catalog?.index
        .filter((i) => i.date === selectedDate)
        .map((i) => i.user) ?? [],
    ),
  ].sort();
  const selectedUser = user ?? users[0];
  return (
    <div>
      <Masthead
        title="Daybook"
        actions={dates.length > 0 && (
        <div className="flex flex-wrap items-end gap-4 text-sm">
          <div className="flex flex-col gap-1.5">
            <span id="daybook-date" className="font-medium">
              Date
            </span>
            <Select
              value={selectedDate}
              onValueChange={(d) => {
                const u = catalog?.index.find((i) => i.date === d)?.user;
                if (u) window.location.hash = dayLink(d, u).slice(1);
              }}
            >
              <SelectTrigger
                aria-labelledby="daybook-date"
                className="min-w-36 tabular-nums"
              >
                <SelectValue placeholder="Choose a date" />
              </SelectTrigger>
              <SelectContent>
                {dates.map((d) => (
                  <SelectItem key={d} value={d} className="tabular-nums">
                    {d}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
          <div className="flex flex-col gap-1.5">
            <span id="daybook-person" className="font-medium">
              Person
            </span>
            <Select
              value={selectedUser}
              onValueChange={(u) => {
                if (selectedDate)
                  window.location.hash = dayLink(selectedDate, u).slice(1);
              }}
            >
              <SelectTrigger
                aria-labelledby="daybook-person"
                className="min-w-48"
              >
                <SelectValue placeholder="Choose a person" />
              </SelectTrigger>
              <SelectContent>
                {users.map((u) => (
                  <SelectItem value={u} key={u}>
                    {catalog?.people?.find((p) => p.user === u)?.name ?? u}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
          {selectedUser && (
            <a className="link pb-1.5" href={personLink(selectedUser)}>
              Persona profile
            </a>
          )}
        </div>
        )}
      >
        What each persona planned, and what the recording shows.
      </Masthead>
      {selectedDate && selectedUser ? (
        <DaybookView
          key={`${selectedDate}/${selectedUser}`}
          date={selectedDate}
          user={selectedUser}
          catalog={catalog}
        />
      ) : (
        <Card>
          <CardHeader>
            <CardTitle>
              <h2>No days available</h2>
            </CardTitle>
          </CardHeader>
          <CardContent className="text-sm">
            {!catalog ||
            catalog.sources.plans !== "ok" ||
            catalog.sources.days !== "ok"
              ? "Plan or recording directories are unavailable. Check the console’s runs directory configuration."
              : "The runs directory has no day plans or recordings yet. They appear here when the controller writes a day."}
          </CardContent>
        </Card>
      )}
    </div>
  );
}

function outcomeVariant(status: string | undefined) {
  return status === "done"
    ? "live"
    : status === "abandoned" || status === "failed"
      ? "lost"
      : status === "unfinished"
        ? "stale"
        : "outline";
}

function DayEvidence({ day }: { day: Daybook }) {
  const data = day.evaluation;
  if (!data) return null;
  const { benchmark, memory, objectives, reasons } = data;
  const ratio = (count: [number, number] | null) =>
    count ? count.join(" of ") : "Unknown";
  const ms = (value: number | null) =>
    value == null ? "Unknown" : value.toLocaleString() + " ms";
  const channels = Object.entries(memory?.channels ?? {});
  return (
    <section className="mt-6 text-sm">
      <div className="grid gap-x-20 gap-y-8 pb-5 md:grid-cols-2">
        <div>
          <h2 className="text-lg font-semibold">Behavior & communication</h2>
          <dl className="mt-2 grid grid-cols-[1fr_auto] gap-x-3 gap-y-1 tabular-nums">
            <dt>Tasks of a familiar type</dt><dd>{ratio(data.repeats)}</dd>
            <dt>DMs with the same first two words</dt><dd>{ratio(data.openings)}</dd>
            <dt>Repeated messages</dt><dd>{ratio(data.duplicates)}</dd>
            <dt>Messages with a question mark</dt><dd>{ratio(data.questions)}</dd>
            <dt>Questions with a time cue</dt><dd>{ratio(data.timed)}</dd>
          </dl>
          <p className="mt-2 text-xs text-muted-foreground">
            Verified work compared with {data.days} completed days in the previous 10.
            Message matches ignore case and spacing. Time cues are a rough measure of specificity.
          </p>
        </div>
        <div className="min-w-0">
          <h2 className="text-lg font-semibold">Memory & planning{memory?.at && ` at ${memory.at}`}</h2>
          {memory ? (
            <>
              <dl className="mt-2 grid grid-cols-[1fr_auto] gap-x-3 gap-y-1 tabular-nums">
                <dt>Open commitments</dt><dd>{memory.open ?? "Unknown"}</dd>
                <dt>Mail questions awaiting follow-up</dt><dd>{memory.pending ?? "Unknown"}</dd>
                <dt>DM threads awaiting a turn</dt><dd>{memory.waiting ?? "Unknown"}</dd>
                <dt>Colleague relationships</dt><dd>{memory.ties ?? "Unknown"}</dd>
              </dl>
              <p className="mt-2 text-xs text-muted-foreground wrap-anywhere">
                Last contact by colleague · {memory.channels == null ? "Unknown" :
                  channels.map(([user, k]) => user + (k === "mail.send" ? " by mail" : " by chat")).join(", ") || "None recorded"}
              </p>
            </>
          ) : <p className="mt-2 text-muted-foreground">No memory snapshot recorded</p>}
        </div>
      </div>
      <div className="space-y-1 border-t py-3 wrap-anywhere">
        {Object.entries(objectives).map(([goal, count]) => (
          <p key={goal}><strong>{ratio(count)} outcomes verified</strong> · {goal}</p>
        ))}
        <p>Agenda reviews · {data.revisions} &nbsp; Recorded changes · {reasons.length}</p>
        {data.review != null && <p>Earlier messages reviewed · {data.review} · {data.sentReview ? "Reply verified" : "No verified reply"}</p>}
        {data.blocked?.map((why, i) => <p key={i}><strong>Response blocked</strong> · {why}</p>)}
        {reasons.map((why, i) => <p key={i} className="text-muted-foreground">{why}</p>)}
      </div>
      {data.forensic && (
        <div className="flex flex-wrap gap-x-5 gap-y-1 border-t py-3 text-xs tabular-nums">
          <strong>Forensic evidence</strong>
          <span>Events per hour · {data.forensic.rate ?? "unknown"}</span>
          <span>Scenario survival · {data.forensic.survival == null ? "unknown" : data.forensic.survival ? "passed" : "failed"}</span>
          <span>Missing types · {data.forensic.missing.join(", ") || "none"}</span>
          {data.forensic.lostCoverage && <span>Newly missing · {data.forensic.lostCoverage.join(", ") || "none"}</span>}
          <span>{data.forensic.human == null ? "No comparison baseline" :
            (data.forensic.human ? "Human baseline" : "Unverified comparison") + " · AUC " + (data.forensic.auc ?? "unknown")}</span>
        </div>
      )}
      {benchmark && (
        <div className="flex flex-wrap gap-x-5 gap-y-1 border-t py-3 text-xs tabular-nums">
          <strong>Roster medians</strong>
          <span>Task {ms(benchmark.task)}</span>
          <span>Observation {ms(benchmark.observe)} including settling</span>
          <span>Settling {ms(benchmark.settle)}</span>
          <span>Reported cost {benchmark.usd == null ? "unknown" : "$" + benchmark.usd.toFixed(5)}
            {" · "}{benchmark.priced ?? "?"}/{benchmark.responses ?? "?"} responses priced
            {" · "}Requests without usage · {benchmark.missing ?? "?"}</span>
        </div>
      )}
    </section>
  );
}

function DaybookView({
  date,
  user,
  catalog,
}: {
  date: string;
  user: string;
  catalog: Catalog | null;
}) {
  const state = useDaybook(date, user);
  const interactions = useInteractions(undefined, date);
  const day = state.data;
  const [onlyProblems, setOnlyProblems] = useState(false);
  if (!day)
    return (
      <>
        <SourceNote state={state} />
        {state.status === "loading" && (
          <div className="space-y-4" aria-hidden="true">
            <Skeleton className="h-11 rounded-xl" />
            <Skeleton className="h-56 rounded-xl" />
            <Skeleton className="h-80 rounded-xl" />
          </div>
        )}
      </>
    );
  const events = currentRun(day.events);
  const ended = events?.some((e) => e.event === "day_end");
  const aborted = events?.some((e) => e.event === "day_aborted");
  const results = events?.filter((e) => e.event === "item_end");
  const done = results?.filter((e) => e.status === "done").length;
  const abandoned = results?.filter((e) => e.status === "abandoned").length;
  const connections = interactions.data?.filter(
    (i) => i.logical?.startsWith(date) && (i.from === user || i.to === user),
  );
  return (
    <>
      <SourceNote state={state} />
      <div className="flex flex-wrap items-center gap-x-5 gap-y-2 text-sm tabular-nums">
        <strong className="font-semibold">
          {date} / {user}
        </strong>
        <Badge
          variant={
            events === null
              ? "stale"
              : aborted
                ? "lost"
                : ended
                  ? "secondary"
                  : "outline"
          }
        >
          {events === null
            ? "Recording unavailable"
            : aborted
              ? "Day aborted"
              : ended
                ? "Day ended"
                : "No day-end recorded"}
        </Badge>
        <span className={cn(!results && "text-stale")}>
          {results
            ? `${done} done, ${abandoned} abandoned, ${results.filter((e) => e.status === "failed").length} failed`
            : "Outcomes unknown"}
        </span>
        <span className="text-muted-foreground">
          {events?.find((e) => e.event === "day_start")?.clock ??
            "Clock mode unknown"}
        </span>
      </div>
      <DayEvidence day={day} />
      <div className="mt-10 mb-5 flex items-center justify-between gap-4">
        <h2 className="text-2xl font-semibold tracking-tight font-stretch-80%">Intent & outcome</h2>
        <Button
          variant="outline"
          size="sm"
          aria-pressed={onlyProblems}
          onClick={() => setOnlyProblems((v) => !v)}
        >
          {onlyProblems ? "Show every item" : "Show unresolved items"}
        </Button>
      </div>
      {day.plan === null ? (
        <p className="rounded-md border border-stale/40 bg-stale/10 px-3 py-2 text-sm">
          Plan unavailable. Any available recording is listed below.
        </p>
      ) : (
        <div>
          {day.plan
            .filter(
              (item) =>
                !onlyProblems || itemRecord(item, events).status !== "done",
            )
            .map((item, i) => {
              const record = itemRecord(item, events);
              const { start, end } = record;
              const evidence =
                start < 0
                  ? []
                  : events!.slice(start, end < 0 ? undefined : end + 1);
              const reason = evidence.findLast(
                (e) => e.event === "task_end" && e.task === item.template,
              )?.reason;
              return (
                <motion.article
                  {...rise(i)}
                  className="group/item relative grid gap-3 pb-7 pl-6 text-sm md:grid-cols-[3fr_2fr] md:gap-10 md:pl-0"
                  key={`${item.at}/${item.template}/${i}`}
                >
                  <span
                    aria-hidden="true"
                    className="absolute top-2 -bottom-2 left-[5px] w-px bg-border group-last/item:hidden md:left-[4.5rem]"
                  />
                  <span
                    aria-hidden="true"
                    className={cn(
                      "absolute top-1.5 left-0 size-[11px] rounded-full border-2 md:left-[calc(4.5rem-5px)]",
                      record.status === "done"
                        ? "border-primary bg-primary"
                        : record.status === "abandoned" || record.status === "failed"
                          ? "border-lost bg-lost"
                          : record.status === "unfinished"
                            ? "border-stale bg-stale"
                            : "border-input bg-background",
                    )}
                  />
                  <div className="grid gap-x-10 md:grid-cols-[3.5rem_1fr]">
                    <time className="font-semibold tabular-nums">
                      {item.at}
                    </time>
                    <div className="min-w-0">
                      <h3 className="text-base font-semibold">
                        {activityName(item.template)}
                      </h3>
                      <p className="text-muted-foreground">
                        {item.context || "No context recorded."}
                      </p>
                      {item.interrupt === "true" && (
                        <Badge variant="secondary" className="mt-1.5">
                          Interruption
                        </Badge>
                      )}
                      {item.handoff && (
                        <p className="mt-1.5 text-xs">
                          Planned handoff to{" "}
                          <a className="link" href={personLink(item.handoff)}>
                            {catalog?.company?.people.find(
                              (p) => p.user === item.handoff,
                            )?.name ?? item.handoff}
                          </a>
                        </p>
                      )}
                    </div>
                  </div>
                  <div className="min-w-0 space-y-1.5">
                    <Badge variant={outcomeVariant(record.status)}>
                      {record.status === "done"
                        ? "Recorded done"
                        : record.status === "unrecorded"
                          ? "No matching item recorded"
                          : record.status === "unfinished"
                            ? "Started; no outcome recorded"
                            : record.status === "unknown"
                              ? "Outcome unknown"
                              : record.status === "abandoned"
                                ? "Task stopped"
                                : humanize(record.status ?? "unknown")}
                    </Badge>
                    {reason && <p>{describeReason(reason)}</p>}
                    {record.attempts > 1 && (
                      <p className="text-muted-foreground tabular-nums">
                        {record.attempts} recorded attempts
                      </p>
                    )}
                    {evidence.length > 0 && (
                      <details className="group">
                        <summary className="cursor-pointer text-muted-foreground hover:text-foreground">
                          Read {evidence.length} records for this attempt
                        </summary>
                        <div className="mt-2">
                          <EventList day={{ ...day, events: evidence }} />
                        </div>
                      </details>
                    )}
                  </div>
                </motion.article>
              );
            })}
        </div>
      )}
      {day.plan?.length === 0 && (
        <p className="py-3 text-sm">No items in this plan.</p>
      )}
      {onlyProblems &&
        day.plan?.length !== 0 &&
        day.plan?.every(
          (item) => itemRecord(item, events).status === "done",
        ) && (
          <p className="py-5 text-sm text-muted-foreground">
            Every planned item has a recorded outcome of done.
          </p>
        )}
      <section className="mt-8">
        <h2 className="mb-3 text-2xl font-semibold tracking-tight font-stretch-80%">Verified connections</h2>
        <div className="text-sm">
          <SourceNote state={interactions} />
          {connections?.length ? (
            <ul className="divide-y">
              {connections.map((i) => (
                <li key={i.id} className="py-2 first:pt-0 last:pb-0">
                  <a className="link" href={personLink(i.from)}>
                    {i.from}
                  </a>{" "}
                  / {humanize(i.kind)} /{" "}
                  <a className="link" href={dayLink(date, i.to)}>
                    {i.to}
                  </a>
                  <span className="block text-muted-foreground">{i.label}</span>
                </li>
              ))}
            </ul>
          ) : (
            <p>No matching connections in the available recent feed.</p>
          )}
        </div>
      </section>
      <details className="mt-8 border-t text-sm">
        <summary className="cursor-pointer py-3 font-semibold">
          Controller record / {day.events?.length ?? "unknown"} events
        </summary>
        <div className="pb-3">
          <p className="mb-3 text-muted-foreground">
            Host timestamps are separate from the logical timeline. Records omit
            screen text and message bodies. Repeated attempts and items missing
            from the plan remain visible here.
          </p>
          <EventList day={day} />
        </div>
      </details>
    </>
  );
}

function describeReason(reason: string): string {
  const [stage, ...parts] = reason.split(":");
  const cause = parts.join(":").trim();
  const stages: Record<string, string> = {
    search: "searching for the requested item",
    send_button: "finding the Send button",
    open_message: "opening the message",
    confirm_save: "confirming the file save",
    save_as: "saving the file",
    reply: "preparing the reply",
  };
  const activity =
    stages[stage.trim()] ?? `working on “${humanize(stage.trim())}”`;
  if (cause === "step budget" || reason === "step budget")
    return reason === "step budget"
      ? "Stopped after reaching the action limit for this task."
      : `Stopped after reaching the action limit while ${activity}.`;
  if (cause === "stuck" || cause === "stagnation")
    return `Stopped because no progress was detected while ${activity}.`;
  if (cause.startsWith("abandon"))
    return `Stopped while ${activity}: ${humanize(cause)}.`;
  return humanize(reason);
}

function EventList({ day }: { day: Daybook }) {
  if (day.events === null) return <p>Recording unavailable.</p>;
  if (!day.events.length) return <p>No complete events recorded.</p>;
  return (
    <ol className="divide-y text-xs">
      {day.events.map((e, i) => (
        <li
          key={i}
          className="grid gap-x-3 py-1.5 sm:grid-cols-[11rem_9rem_1fr]"
        >
          <time
            title="Host time"
            className="text-muted-foreground tabular-nums"
          >
            {e.host_ms
              ? new Date(e.host_ms).toLocaleString()
              : "Host time unknown"}
          </time>
          <strong className="font-medium">{humanize(e.event)}</strong>
          <span className="break-words text-muted-foreground tabular-nums">
            {[
              e.logical,
              e.template ?? e.task,
              e.subgoal,
              e.status,
              e.reason,
              e.by && `checked by ${e.by}`,
            ]
              .filter(Boolean)
              .join(" / ")}
          </span>
        </li>
      ))}
    </ol>
  );
}
