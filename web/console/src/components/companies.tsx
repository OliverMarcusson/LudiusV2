import { useEffect, useRef, useState } from "react";
import { ImagePlus, Play, Plus, Sparkles, Trash2, TriangleAlert, Users } from "lucide-react";
import { toast } from "sonner";
import { Avatar, AvatarFallback, AvatarImage } from "@/components/ui/avatar";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Slider } from "@/components/ui/slider";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import {
  type Catalog,
  type CompanyDetail,
  type CompanyJob,
  type CompanyJobKind,
  type NewCompanyOptions,
  activateCompany,
  addCompanyStaff,
  companyLink,
  generateCompany,
  generateCompanyImages,
  removeCompany,
  useCompanies,
  useCompany,
  useCompanyJob,
  useRun,
  useRunControl,
} from "@/lib/console";
import { Masthead } from "./masthead";
import { Group, Label } from "./run-controls";

const JOB_TITLE: Record<CompanyJobKind, string> = {
  new: "Generating company",
  staff: "Generating staff",
  images: "Generating images",
  activate: "Activating on the range",
  remove: "Removing company",
};

function errorText(e: unknown, fallback: string): string {
  return e instanceof Error ? e.message : fallback;
}

/** Toast (and navigate) once a job this page started has ended. */
function finishJob(job: CompanyJob) {
  if (job.error || job.exitCode !== 0) {
    toast.error(job.error ?? "The company job failed");
    return;
  }
  const slug = job.result?.slug;
  if (job.kind === "new") {
    const missing = (job.result?.images as { missing?: unknown } | undefined)?.missing;
    if (Array.isArray(missing) && missing.length > 0) {
      toast.warning(`Company generated, but ${missing.length} images are missing. Open it to generate them.`);
    } else {
      toast.success("Company generated");
    }
    if (typeof slug === "string") window.location.hash = companyLink(slug).slice(1);
  } else if (job.kind === "staff") {
    const added = job.result?.added;
    toast.success(Array.isArray(added) ? `Added ${added.length} people` : "Staff added");
  } else if (job.kind === "images") {
    toast.success("Images generated");
  } else if (job.kind === "activate") {
    toast.success("Company activated on the range");
  } else if (job.kind === "remove") {
    toast.success("Company removed");
    window.location.hash = "#/companies";
  }
}

function useJobFinish(job: CompanyJob | null, started: number | null) {
  const handled = useRef<number | null>(null);
  useEffect(() => {
    if (!job || started === null || job.startedAt !== started || job.active || handled.current === started) return;
    handled.current = started;
    finishJob(job);
  }, [job, started]);
}

function JobPanel({ job }: { job: CompanyJob }) {
  const ref = useRef<HTMLPreElement>(null);
  useEffect(() => {
    if (ref.current) ref.current.scrollTop = ref.current.scrollHeight;
  }, [job.logs.length]);
  const failed = !job.active && (job.error !== null || job.exitCode !== 0);
  return (
    <section aria-label="Company job" className="border-y py-5">
      <div className="flex items-center gap-3">
        <span
          className={`size-2 shrink-0 rounded-full ${job.active ? "bg-live" : failed ? "bg-lost" : "bg-muted-foreground"}`}
          aria-hidden="true"
        />
        <p className="text-sm font-medium">
          {job.kind ? JOB_TITLE[job.kind] : "Company job"}
          {job.slug && <span className="font-normal text-muted-foreground"> · {job.slug}</span>}
          {!job.active && <span className="font-normal text-muted-foreground"> · {failed ? "failed" : "done"}</span>}
        </p>
        {job.active && <p className="text-xs text-muted-foreground">This can take a few minutes. Keep this page open or come back.</p>}
      </div>
      {job.error && (
        <p role="alert" className="mt-3 rounded-md border border-lost/40 bg-lost/10 px-3 py-2 text-xs">
          {job.error}
        </p>
      )}
      {job.logs.length > 0 && (
        <pre
          ref={ref}
          className="mt-3 max-h-64 overflow-auto rounded-md border bg-muted/60 p-3 font-mono text-xs leading-relaxed"
        >
          {job.logs.join("\n")}
        </pre>
      )}
    </section>
  );
}

function ReadOnly() {
  return (
    <p className="rounded-md border px-4 py-3 text-sm text-muted-foreground">
      This console is read only. Start it with CONSOLE_RUN_CONTROL=1 or CONSOLE_RUN_SCRIPT to generate, activate or
      remove companies.
    </p>
  );
}

/** The company's logo, or its first letter while it has none. The logo is transparent: contained, never cropped. */
function CompanyMark({ src, name, className }: { src: string | null; name: string; className: string }) {
  return src ? (
    <img src={src} alt="" className={`${className} shrink-0 object-contain`} />
  ) : (
    <span
      aria-hidden="true"
      className={`${className} flex shrink-0 items-center justify-center rounded-md border text-xs font-medium text-muted-foreground`}
    >
      {name.slice(0, 1).toUpperCase()}
    </span>
  );
}

const initials = (name: string) =>
  name
    .split(" ")
    .map((n) => n[0])
    .slice(0, 2)
    .join("");

const formatDate = (iso: string) => {
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? iso : d.toLocaleDateString();
};

function formatHours(hours: unknown): string {
  if (typeof hours === "string") return hours;
  if (Array.isArray(hours)) return hours.map(String).join("–");
  if (hours && typeof hours === "object") {
    const h = hours as Record<string, unknown>;
    if (h.start !== undefined && h.end !== undefined) return `${String(h.start)}–${String(h.end)}`;
    return JSON.stringify(hours);
  }
  return "";
}

const parseSeed = (raw: string) => {
  const n = Number.parseInt(raw, 10);
  return raw.trim() && Number.isSafeInteger(n) && n >= 0 ? n : undefined;
};

function NewCompany({ job, onStarted }: { job: CompanyJob; onStarted: (startedAt: number | null) => void }) {
  const [fields, setFields] = useState({ name: "", industry: "", city: "", country: "", departments: "", notes: "", seed: "" });
  const [size, setSize] = useState<number | null>(null);
  const [pending, setPending] = useState(false);
  const set = (key: keyof typeof fields) => (e: { target: { value: string } }) =>
    setFields((f) => ({ ...f, [key]: e.target.value }));
  const blank = size === null && Object.values(fields).every((v) => !v.trim());
  const busy = job.active || pending;

  async function onSubmit(e: React.FormEvent) {
    e.preventDefault();
    const options: NewCompanyOptions = {
      name: fields.name,
      industry: fields.industry,
      city: fields.city,
      country: fields.country,
      departments: fields.departments.split(",").map((d) => d.trim()).filter(Boolean),
      notes: fields.notes,
      seed: parseSeed(fields.seed),
      size: size ?? undefined,
    };
    setPending(true);
    try {
      const started = await generateCompany(options);
      onStarted(started.startedAt);
      toast("Generating company");
    } catch (err) {
      toast.error(errorText(err, "Failed to start generation"));
    } finally {
      setPending(false);
    }
  }

  return (
    <form onSubmit={onSubmit}>
      <div className="flex items-start gap-3 pb-5">
        <Sparkles className="mt-0.5 size-4 shrink-0 text-primary" aria-hidden="true" />
        <p className="max-w-prose text-sm">
          <span className="font-medium">Every field is optional.</span> Leave everything blank and Ludius invents the
          whole company: name, industry, city, departments, projects and a full staff. Fill in only what you want to
          steer.
        </p>
      </div>
      <Group title="Company" note="Anything left blank is invented.">
        <div className="grid gap-4 sm:grid-cols-2 xl:grid-cols-4">
          {(
            [
              ["name", "Name", "Invented"],
              ["industry", "Industry", "Invented"],
              ["city", "City", "Invented"],
              ["country", "Country", "Invented"],
            ] as const
          ).map(([key, label, placeholder]) => (
            <div key={key}>
              <Label htmlFor={`company-${key}`}>{label}</Label>
              <Input
                id={`company-${key}`}
                value={fields[key]}
                maxLength={80}
                placeholder={placeholder}
                onChange={set(key)}
                className="h-9"
              />
            </div>
          ))}
        </div>
      </Group>
      <Group title="Staff" note="How many people to generate, and the departments they work in.">
        <div className="grid gap-4 lg:grid-cols-2">
          <div>
            <div className="mb-2 flex items-baseline justify-between gap-2">
              <label htmlFor="company-size" className="text-xs font-medium text-muted-foreground">
                Staff size
              </label>
              <span className="flex items-center gap-2">
                <span className="text-xs font-medium tabular-nums">{size ?? 12}</span>
                {size === null && <span className="text-xs text-muted-foreground">default</span>}
              </span>
            </div>
            <Slider
              id="company-size"
              aria-label="Staff size"
              min={4}
              max={40}
              step={1}
              value={[size ?? 12]}
              onValueChange={(v) => typeof v[0] === "number" && setSize(v[0])}
            />
            <div className="mt-1.5 flex justify-between text-[11px] text-muted-foreground tabular-nums">
              <span>4</span>
              <span>12</span>
              <span>40</span>
            </div>
          </div>
          <div>
            <Label htmlFor="company-departments">Departments (comma separated)</Label>
            <Input
              id="company-departments"
              value={fields.departments}
              placeholder="Sales, Engineering, Support (invented if blank)"
              onChange={set("departments")}
              className="h-9"
            />
          </div>
        </div>
      </Group>
      <Group title="Steering" note="Free text for anything else, and a seed to repeat a result.">
        <div className="grid gap-4 lg:grid-cols-[1fr_12rem]">
          <div>
            <Label htmlFor="company-notes">Anything else Ludius should know</Label>
            <textarea
              id="company-notes"
              value={fields.notes}
              maxLength={2000}
              rows={4}
              placeholder="For example: family-run, two offices, a recent merger, slightly chaotic IT."
              onChange={set("notes")}
              className="w-full min-w-0 rounded-lg border border-input bg-card px-2.5 py-2 text-sm outline-none placeholder:text-muted-foreground focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50 dark:bg-input/30"
            />
          </div>
          <div>
            <Label htmlFor="company-seed">Seed</Label>
            <Input
              id="company-seed"
              type="number"
              min={0}
              value={fields.seed}
              placeholder="Random"
              onChange={set("seed")}
              className="h-9 tabular-nums"
            />
          </div>
        </div>
      </Group>
      <div className="flex">
        <Button type="submit" size="lg" className="px-4" disabled={busy}>
          <Sparkles className="size-3.5" aria-hidden="true" />
          {pending ? "Starting…" : blank ? "Let Ludius invent a company" : "Generate company"}
        </Button>
      </div>
    </form>
  );
}

function Catalogue() {
  const list = useCompanies();
  const jobState = useCompanyJob();
  const job = jobState.data;
  const [started, setStarted] = useState<number | null>(null);
  useJobFinish(job, started);
  const companies = list.data;

  return (
    <div className="space-y-6">
      <Masthead title="Companies">
        Generated companies, each with its own staff. Activate one to make it the company on the range; the{" "}
        <a className="link" href="#/company">
          Company
        </a>{" "}
        tab shows the one active now.
      </Masthead>

      {job && (job.active || (started !== null && job.startedAt === started)) && <JobPanel job={job} />}

      <section aria-label="Catalogue">
        {!companies ? (
          <p className="text-sm text-muted-foreground">
            {list.status === "loading" ? "Reading the catalogue…" : `Catalogue unavailable: ${list.error}`}
          </p>
        ) : companies.length === 0 ? (
          <p className="rounded-xl border border-dashed p-5 text-sm text-muted-foreground">No companies yet. Generate the first one below.</p>
        ) : (
          <div className="border-y">
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>Company</TableHead>
                  <TableHead>Industry</TableHead>
                  <TableHead>City</TableHead>
                  <TableHead className="text-right">Staff</TableHead>
                  <TableHead>Created</TableHead>
                  <TableHead>
                    <span className="sr-only">Status</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {companies.map((c) => (
                  <TableRow key={c.slug}>
                    <TableCell>
                      <div className="flex items-center gap-3">
                        <CompanyMark src={c.logo} name={c.company} className="size-8" />
                        <a className="link font-medium" href={companyLink(c.slug)}>
                          {c.company}
                        </a>
                      </div>
                    </TableCell>
                    <TableCell>{c.industry}</TableCell>
                    <TableCell>{c.city}</TableCell>
                    <TableCell className="text-right tabular-nums">{c.staff}</TableCell>
                    <TableCell className="tabular-nums">{formatDate(c.created)}</TableCell>
                    <TableCell>{c.active && <Badge variant="live">Active on range</Badge>}</TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </div>
        )}
      </section>

      <section aria-label="New company">
        <h2 className="pt-8 text-4xl font-semibold tracking-tight font-stretch-80%">New company</h2>
        <div className="mt-4">
          {job === null ? null : job.enabled ? <NewCompany job={job} onStarted={setStarted} /> : <ReadOnly />}
        </div>
      </section>
    </div>
  );
}

function Images({ detail, job, onStarted }: { detail: CompanyDetail; job: CompanyJob; onStarted: (startedAt: number | null) => void }) {
  const [pending, setPending] = useState(false);
  const missing = detail.images.missing.length;

  async function onGenerate() {
    setPending(true);
    try {
      const started = await generateCompanyImages(detail.meta.slug);
      onStarted(started.startedAt);
      toast(`Generating ${missing} ${missing === 1 ? "image" : "images"}`);
    } catch (err) {
      toast.error(errorText(err, "Failed to start image generation"));
    } finally {
      setPending(false);
    }
  }

  return (
    <div className="flex flex-wrap items-center gap-4">
      <Button type="button" size="sm" variant="outline" disabled={missing === 0 || job.active || pending} onClick={onGenerate}>
        <ImagePlus className="size-3.5" aria-hidden="true" />
        {pending ? "Starting…" : "Generate missing images"}
      </Button>
      <p className="text-sm text-muted-foreground">
        {missing === 0
          ? "The logo and every portrait exist."
          : `${missing} missing: ${detail.images.missing.join(", ")}`}
      </p>
    </div>
  );
}

function AddStaff({ slug, job, onStarted }: { slug: string; job: CompanyJob; onStarted: (startedAt: number | null) => void }) {
  const [count, setCount] = useState(3);
  const [roles, setRoles] = useState("");
  const [pending, setPending] = useState(false);

  async function onSubmit(e: React.FormEvent) {
    e.preventDefault();
    setPending(true);
    try {
      const started = await addCompanyStaff(slug, count, roles);
      onStarted(started.startedAt);
      toast(`Generating ${count} more ${count === 1 ? "person" : "people"}`);
    } catch (err) {
      toast.error(errorText(err, "Failed to add staff"));
    } finally {
      setPending(false);
    }
  }

  return (
    <form onSubmit={onSubmit} className="flex flex-wrap items-end gap-4">
      <div className="w-28">
        <Label htmlFor="staff-count">People (1–20)</Label>
        <Input
          id="staff-count"
          type="number"
          min={1}
          max={20}
          value={count}
          onChange={(e) => setCount(Math.min(20, Math.max(1, Number(e.target.value) || 1)))}
          className="h-9 tabular-nums"
        />
      </div>
      <div className="min-w-64 flex-1">
        <Label htmlFor="staff-roles">Role hints (optional)</Label>
        <Input
          id="staff-roles"
          value={roles}
          maxLength={500}
          placeholder="For example: two engineers and a designer"
          onChange={(e) => setRoles(e.target.value)}
          className="h-9"
        />
      </div>
      <Button type="submit" size="sm" disabled={job.active || pending}>
        <Plus className="size-3.5" aria-hidden="true" />
        {pending ? "Starting…" : "Add staff"}
      </Button>
    </form>
  );
}

function Activate({
  detail,
  catalog,
  job,
  runBusy,
  onStarted,
}: {
  detail: CompanyDetail;
  catalog: Catalog | null;
  job: CompanyJob;
  runBusy: boolean;
  onStarted: (startedAt: number | null) => void;
}) {
  const desktops = catalog?.people ?? [];
  const staff = detail.staff;
  const [slots, setSlots] = useState<string[]>([]);
  const [armed, setArmed] = useState(false);
  const [pending, setPending] = useState(false);
  const picks = desktops.map((_, i) => slots[i] ?? "");
  const complete = desktops.length > 0 && picks.every((u) => staff.some((s) => s.user === u));
  const enough = staff.length >= desktops.length;
  const blocked = runBusy ? "A run is active. Stop it before switching the range's company." : null;

  function pick(i: number, user: string) {
    setSlots(desktops.map((_, j) => (j === i ? user : (slots[j] ?? ""))));
    setArmed(false);
  }

  function autoFill() {
    setSlots(staff.slice(0, desktops.length).map((s) => s.user));
    setArmed(false);
  }

  async function onActivate() {
    if (!armed) {
      setArmed(true);
      return;
    }
    setPending(true);
    try {
      const started = await activateCompany(detail.meta.slug, picks);
      onStarted(started.startedAt);
      toast("Activating company on the range");
    } catch (err) {
      toast.error(errorText(err, "Failed to start activation"));
    } finally {
      setPending(false);
      setArmed(false);
    }
  }

  if (desktops.length === 0) {
    return <p className="text-sm text-muted-foreground">The range has no desktops to put people on.</p>;
  }
  return (
    <div className="space-y-4">
      <p className="max-w-prose text-sm text-muted-foreground">
        The range has {desktops.length} desktops. Choose who sits at each, in desktop order. Everyone else on the
        staff still gets an account and a mailbox.
      </p>
      {!enough && (
        <p className="text-sm">
          This company has {staff.length} staff but the range needs {desktops.length}. Add staff first.
        </p>
      )}
      <ol className="grid gap-x-6 gap-y-2 sm:grid-cols-2 xl:grid-cols-3">
        {desktops.map((p, i) => (
          <li key={p.user} className="flex items-center gap-2">
            <span className="w-16 shrink-0 text-xs text-muted-foreground tabular-nums">Desktop {i + 1}</span>
            <Select value={picks[i]} onValueChange={(u) => pick(i, u)}>
              <SelectTrigger aria-label={`Person for desktop ${i + 1}`} className="min-w-0 flex-1">
                <SelectValue placeholder="Choose a person" />
              </SelectTrigger>
              <SelectContent>
                {staff
                  .filter((s) => s.user === picks[i] || !picks.includes(s.user))
                  .map((s) => (
                    <SelectItem key={s.user} value={s.user}>
                      {s.name} · {s.role}
                    </SelectItem>
                  ))}
              </SelectContent>
            </Select>
          </li>
        ))}
      </ol>
      {armed && (
        <p role="alert" className="flex items-start gap-2 text-sm">
          <TriangleAlert className="mt-0.5 size-4 shrink-0 text-stale" aria-hidden="true" />
          <span>
            This switches the range&apos;s company to {detail.narrative.company}. The current company&apos;s history
            (plans, days, recordings, portraits) is archived, and Ludius re-provisions the Active Directory accounts,
            mailboxes and desktop logons for all {staff.length} staff. Press the button again to go ahead.
          </span>
        </p>
      )}
      {blocked && <p className="text-xs text-muted-foreground">{blocked}</p>}
      <div className="flex flex-wrap items-center gap-2">
        <Button type="button" variant="outline" size="sm" disabled={job.active || pending} onClick={autoFill}>
          <Users className="size-3.5" aria-hidden="true" />
          Fill in order
        </Button>
        <Button
          type="button"
          size="sm"
          variant={armed ? "destructive" : "default"}
          disabled={!complete || !enough || job.active || pending || runBusy}
          onClick={onActivate}
        >
          <Play className="size-3.5" aria-hidden="true" />
          {pending
            ? "Starting…"
            : armed
              ? "Confirm: switch the range"
              : detail.active
                ? "Re-activate on range"
                : "Activate on range"}
        </Button>
        {armed && (
          <Button type="button" variant="ghost" size="sm" onClick={() => setArmed(false)}>
            Cancel
          </Button>
        )}
      </div>
    </div>
  );
}

function Remove({ detail, job, runBusy, onStarted }: { detail: CompanyDetail; job: CompanyJob; runBusy: boolean; onStarted: (startedAt: number | null) => void }) {
  const [armed, setArmed] = useState(false);
  const [pending, setPending] = useState(false);

  async function onRemove() {
    if (!armed) {
      setArmed(true);
      return;
    }
    setPending(true);
    try {
      const started = await removeCompany(detail.meta.slug);
      onStarted(started.startedAt);
    } catch (err) {
      toast.error(errorText(err, "Failed to remove the company"));
    } finally {
      setPending(false);
      setArmed(false);
    }
  }

  if (detail.active) {
    return <p className="text-sm text-muted-foreground">Active on the range. Activate another company before removing this one.</p>;
  }
  return (
    <div className="space-y-3">
      {armed && (
        <p role="alert" className="flex items-start gap-2 text-sm">
          <TriangleAlert className="mt-0.5 size-4 shrink-0 text-stale" aria-hidden="true" />
          Removing {detail.narrative.company} deletes its staff, story and archived history for good. Press the button
          again to delete it.
        </p>
      )}
      <div className="flex items-center gap-2">
        <Button type="button" variant={armed ? "destructive" : "outline"} size="sm" disabled={job.active || pending || runBusy} onClick={onRemove}>
          <Trash2 className="size-3.5" aria-hidden="true" />
          {pending ? "Removing…" : armed ? "Confirm: delete company" : "Remove company"}
        </Button>
        {armed && (
          <Button type="button" variant="ghost" size="sm" onClick={() => setArmed(false)}>
            Cancel
          </Button>
        )}
      </div>
    </div>
  );
}

function CompanyPage({ slug, catalog }: { slug: string; catalog: Catalog | null }) {
  const state = useCompany(slug);
  const jobState = useCompanyJob();
  const job = jobState.data;
  const runControl = useRunControl().data;
  const runPhase = useRun().data?.phase ?? "";
  const runBusy = Boolean(runControl?.active) || ["planning", "preparing", "running"].includes(runPhase);
  const [started, setStarted] = useState<number | null>(null);
  useJobFinish(job, started);
  const detail = state.data;

  if (!detail) {
    return (
      <div className="space-y-3">
        <a className="link text-sm" href="#/companies">
          All companies
        </a>
        <p className="text-sm text-muted-foreground">
          {state.status === "loading" ? "Reading the company…" : `Company unavailable: ${state.error}`}
        </p>
      </div>
    );
  }
  const { narrative, staff } = detail;
  const brief = detail.meta.brief ?? {};
  const names = new Map(narrative.people.map((p) => [p.user, p.name]));
  const managerOf = (user: string) => narrative.people.find((p) => p.user === user)?.manager;
  const industry = typeof brief.industry === "string" ? brief.industry : "";

  return (
    <div className="space-y-6">
      <Masthead
        title={narrative.company}
        media={<CompanyMark src={detail.images.logo} name={narrative.company} className="size-16" />}
        actions={
          <div className="flex items-center gap-3">
            {detail.active && <Badge variant="live">Active on range</Badge>}
            <Button asChild variant="outline" size="sm">
              <a href="#/companies">All companies</a>
            </Button>
          </div>
        }
      >
        {[narrative.city, industry, `${staff.length} staff`, `created ${formatDate(detail.meta.created)}`].filter(Boolean).join(" · ")}
      </Masthead>
      {narrative.summary && <p className="mb-10 max-w-prose text-xl leading-relaxed text-pretty">{narrative.summary}</p>}

      {job && (job.active || (started !== null && job.startedAt === started)) && <JobPanel job={job} />}

      {(narrative.projects.length > 0 || narrative.events.length > 0) && (
        <div>
          {narrative.projects.length > 0 && (
            <Group title="Projects">
              <ul className="divide-y text-sm">
                {narrative.projects.map((p) => (
                  <li key={p} className="py-2 first:pt-0 last:pb-0">
                    {p}
                  </li>
                ))}
              </ul>
            </Group>
          )}
          {narrative.events.length > 0 && (
            <Group title="Events">
              <ol className="text-sm">
                {narrative.events.map((e, i) => (
                  <li key={i} className="grid grid-cols-[6.5rem_1fr] gap-3 border-b py-2 first:pt-0 last:border-b-0">
                    <time className="text-muted-foreground tabular-nums">{e.date}</time>
                    <p>{e.what}</p>
                  </li>
                ))}
              </ol>
            </Group>
          )}
        </div>
      )}

      <Group wide title="Staff" note={`${staff.length} people. Every one is a full persona that can sit at a desktop.`}>
        <Table>
          <TableHeader>
            <TableRow>
              <TableHead>
                <span className="sr-only">Portrait</span>
              </TableHead>
              <TableHead>Name</TableHead>
              <TableHead>User</TableHead>
              <TableHead>Role</TableHead>
              <TableHead>Department</TableHead>
              <TableHead>Manager</TableHead>
              <TableHead>Hours</TableHead>
              <TableHead>Time zone</TableHead>
              <TableHead>Style</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {staff.map((s) => {
              const manager = managerOf(s.user);
              return (
                <TableRow key={s.user}>
                  <TableCell>
                    <Avatar aria-hidden="true">
                      {detail.images.portraits[s.user] && <AvatarImage src={detail.images.portraits[s.user]} alt="" />}
                      <AvatarFallback className="font-medium text-foreground">{initials(s.name)}</AvatarFallback>
                    </Avatar>
                  </TableCell>
                  <TableCell className="font-medium">{s.name}</TableCell>
                  <TableCell className="font-mono text-xs">{s.user}</TableCell>
                  <TableCell>{s.role}</TableCell>
                  <TableCell>{s.department}</TableCell>
                  <TableCell>{manager ? (names.get(manager) ?? manager) : ""}</TableCell>
                  <TableCell className="tabular-nums">{formatHours(s.hours)}</TableCell>
                  <TableCell>{s.tz}</TableCell>
                  <TableCell className="max-w-64 truncate" title={s.style}>
                    {s.style}
                  </TableCell>
                </TableRow>
              );
            })}
          </TableBody>
        </Table>
      </Group>

      {job === null ? null : !job.enabled ? (
        <ReadOnly />
      ) : (
        <>
          <Group title="Images" note="The logo and a portrait for everyone on the org chart. New companies and new staff get theirs automatically.">
            <Images detail={detail} job={job} onStarted={setStarted} />
          </Group>
          <Group title="Add staff" note="New people report to someone already on the chart.">
            <AddStaff slug={slug} job={job} onStarted={setStarted} />
          </Group>
          <Group title="Activate on range" note="Makes this the range's company.">
            <Activate detail={detail} catalog={catalog} job={job} runBusy={runBusy} onStarted={setStarted} />
          </Group>
          <Group title="Remove">
            <Remove detail={detail} job={job} runBusy={runBusy} onStarted={setStarted} />
          </Group>
        </>
      )}
    </div>
  );
}

export function Companies({ catalog, slug }: { catalog: Catalog | null; slug?: string }) {
  return slug ? <CompanyPage key={slug} slug={slug} catalog={catalog} /> : <Catalogue />;
}
