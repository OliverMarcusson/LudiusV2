import { useEffect, useRef, useState } from "react";
import { Play, Plus, Power, RotateCw, Trash2, TriangleAlert } from "lucide-react";
import { toast } from "sonner";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import {
  type InfraJob,
  type InfraStatus,
  type InfraVm,
  type VmOp,
  addDesktop,
  removeDesktop,
  setFeature,
  useInfra,
  useInfraJob,
  vmPower,
} from "@/lib/infra";
import { ProgressBar } from "./progress-bar";
import { Group, Label } from "./run-controls";

const FEATURE_LABEL: Record<string, string> = { mail: "Mail", chat: "Chat", intranet: "Intranet", share: "File share" };

function errorText(e: unknown, fallback: string): string {
  return e instanceof Error ? e.message : fallback;
}

const gb = (mb: number) => `${(mb / 1024).toFixed(1)} GB`;

/** Toast once a job this page started has ended. */
function useJobFinish(job: InfraJob | null, started: number | null) {
  const handled = useRef<number | null>(null);
  useEffect(() => {
    if (!job || started === null || job.startedAt !== started || job.active || handled.current === started) return;
    handled.current = started;
    const label = `${job.kind ?? "Infra job"}${job.target ? ` ${job.target}` : ""}`;
    if (job.error || job.exitCode !== 0) toast.error(`${label} failed`);
    else toast.success(`${label} done`);
  }, [job, started]);
}

function JobPanel({ job }: { job: InfraJob }) {
  const ref = useRef<HTMLPreElement>(null);
  useEffect(() => {
    if (ref.current) ref.current.scrollTop = ref.current.scrollHeight;
  }, [job.logs.length]);
  const failed = !job.active && (job.error !== null || job.exitCode !== 0);
  return (
    <section aria-label="Infra job" className="border-y py-5">
      <div className="flex items-center gap-3">
        <span
          className={`size-2 shrink-0 rounded-full ${job.active ? "bg-live" : failed ? "bg-lost" : "bg-muted-foreground"}`}
          aria-hidden="true"
        />
        <p className="text-sm font-medium">
          {job.kind}
          {job.target && <span className="font-normal text-muted-foreground"> · {job.target}</span>}
          {!job.active && <span className="font-normal text-muted-foreground"> · {failed ? "failed" : "done"}</span>}
        </p>
        {job.active && <p className="text-xs text-muted-foreground">A new desktop takes 20 minutes or more. Keep this page open or come back.</p>}
      </div>
      {job.error && (
        <p role="alert" className="mt-3 rounded-md border border-lost/40 bg-lost/10 px-3 py-2 text-xs">
          {job.error}
        </p>
      )}
      {job.logs.length > 0 && (
        <pre ref={ref} className="mt-3 max-h-64 overflow-auto rounded-md border bg-muted/60 p-3 font-mono text-xs leading-relaxed">
          {job.logs.join("\n")}
        </pre>
      )}
    </section>
  );
}

function Host({ s }: { s: InfraStatus }) {
  const h = s.host;
  const used = 1 - h.mem_available_mb / h.mem_total_mb;
  return (
    <Group wide title="Host" note="This machine. Every desktop takes its RAM from here.">
      <dl className="grid grid-cols-2 gap-x-6 gap-y-3 sm:grid-cols-4">
        <div>
          <dt className="text-sm text-muted-foreground">RAM available</dt>
          <dd className="text-3xl font-semibold tabular-nums font-stretch-80%">
            {gb(h.mem_available_mb)} <span className="text-base font-normal text-muted-foreground">of {gb(h.mem_total_mb)}</span>
          </dd>
          <ProgressBar className="mt-1.5" value={used * 100} tone={used > 0.85 ? "bg-lost" : undefined} />
        </div>
        <div>
          <dt className="text-sm text-muted-foreground">CPU load</dt>
          <dd className="text-3xl font-semibold tabular-nums font-stretch-80%">
            {h.load[0].toFixed(1)} <span className="text-base font-normal text-muted-foreground">on {h.cpus} CPUs</span>
          </dd>
        </div>
        <div>
          <dt className="text-sm text-muted-foreground">Disk free</dt>
          <dd className="text-3xl font-semibold tabular-nums font-stretch-80%">{h.disk_free_gb.toFixed(0)} GB</dd>
        </div>
        <div>
          <dt className="text-sm text-muted-foreground">Host agent</dt>
          <dd className="text-3xl font-semibold font-stretch-80%">{h.agent ? "Up" : <span className="text-lost">Down</span>}</dd>
        </div>
      </dl>
    </Group>
  );
}

type Armed = { vmid: number; op: VmOp | "remove" } | null;

const ARM_TEXT: Record<VmOp | "remove", string> = {
  start: "Start",
  stop: "Shut down",
  restart: "Restart",
  remove: "Remove",
};

function VmRow({ vm, locked, armed, onArm, onRun }: { vm: InfraVm; locked: boolean; armed: Armed; onArm: (a: Armed) => void; onRun: (op: VmOp | "remove", vmid: number) => void }) {
  const on = vm.pid !== null || vm.state === "running";
  const mine = armed?.vmid === vm.vmid ? armed.op : null;
  // shutting down, restarting and removing end someone's session: they take a second click
  const press = (op: VmOp | "remove") => (op === "start" || mine === op ? onRun(op, vm.vmid) : onArm({ vmid: vm.vmid, op }));
  const button = (op: VmOp | "remove", Icon: typeof Play) => (
    <Button
      type="button"
      size="sm"
      variant={mine === op ? "destructive" : "ghost"}
      disabled={locked}
      onClick={() => press(op)}
      aria-label={`${ARM_TEXT[op]} ${vm.name}`}
    >
      <Icon className="size-3.5" aria-hidden="true" />
      {mine === op ? `Confirm: ${ARM_TEXT[op].toLowerCase()}` : ARM_TEXT[op]}
    </Button>
  );
  return (
    <TableRow>
      <TableCell>
        <span className="font-medium">{vm.name}</span>
        <span className="ml-2 text-xs text-muted-foreground tabular-nums">{vm.vmid}</span>
        {vm.template_ok === false && (
          <Badge variant="outline" className="ml-2" title="The running command line differs from the lab template; a restart starts it from the template">
            hand-started
          </Badge>
        )}
      </TableCell>
      <TableCell>{vm.server ? <span className="text-muted-foreground">range server</span> : vm.user ?? <span className="text-muted-foreground">none</span>}</TableCell>
      <TableCell>
        <span className="inline-flex items-center gap-2">
          <span className={`size-2 rounded-full ${vm.state === "running" ? "bg-live" : on ? "bg-stale" : "bg-muted-foreground"}`} aria-hidden="true" />
          {vm.state}
        </span>
      </TableCell>
      <TableCell className="tabular-nums">{vm.rss_mb !== null ? `${gb(vm.rss_mb)} / ${gb(vm.ram_mb ?? 0)}` : "–"}</TableCell>
      <TableCell className="tabular-nums">{vm.cpu_pct !== null ? `${vm.cpu_pct.toFixed(0)} %` : "–"}</TableCell>
      <TableCell className="text-right">
        <div className="flex justify-end gap-1">
          {on ? (
            <>
              {button("restart", RotateCw)}
              {button("stop", Power)}
            </>
          ) : (
            button("start", Play)
          )}
          {!vm.server && button("remove", Trash2)}
          {mine && (
            <Button type="button" variant="ghost" size="sm" onClick={() => onArm(null)}>
              Cancel
            </Button>
          )}
        </div>
      </TableCell>
    </TableRow>
  );
}

function Machines({ s, locked, onStarted }: { s: InfraStatus; locked: boolean; onStarted: (at: number | null) => void }) {
  const [armed, setArmed] = useState<Armed>(null);
  async function run(op: VmOp | "remove", vmid: number) {
    setArmed(null);
    try {
      const job = op === "remove" ? await removeDesktop(vmid) : await vmPower(op, vmid);
      onStarted(job.startedAt);
    } catch (err) {
      toast.error(errorText(err, `Failed to ${op} ${vmid}`));
    }
  }
  const target = armed && s.vms.find((v) => v.vmid === armed.vmid);
  return (
    <Group wide title="Machines" note={s.hyperv ? "Remove shuts down and parks the VM with its disk and checkpoints intact. Adding a desktop reuses an available slot." : "Shut down asks Windows first, then forces it off after three minutes. Remove keeps the disk under removed/ and the mailbox (as shared)."}>
      {armed && target && armed.op !== "start" && (
        <p role="alert" className="mb-3 flex items-start gap-2 text-sm">
          <TriangleAlert className="mt-0.5 size-4 shrink-0 text-stale" aria-hidden="true" />
          {armed.op === "remove"
            ? `Removing ${target.name} shuts it down, takes it off the range${!s.hyperv && target.user ? ` and turns ${target.user}'s mailbox into a shared mailbox` : ""}. Press the button again to remove it.`
            : `${ARM_TEXT[armed.op]} ends the session on ${target.name}. Press the button again to continue.`}
        </p>
      )}
      <div className="overflow-x-auto">
        <Table>
          <TableHeader>
            <TableRow>
              <TableHead>VM</TableHead>
              <TableHead>Persona</TableHead>
              <TableHead>State</TableHead>
              <TableHead>RAM used</TableHead>
              <TableHead>CPU</TableHead>
              <TableHead className="text-right">
                <span className="sr-only">Actions</span>
              </TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {s.vms.map((vm) => (
              <VmRow key={vm.vmid} vm={vm} locked={locked} armed={armed} onArm={setArmed} onRun={run} />
            ))}
          </TableBody>
        </Table>
      </div>
    </Group>
  );
}

function AddDesktop({ s, locked, onStarted }: { s: InfraStatus; locked: boolean; onStarted: (at: number | null) => void }) {
  const [user, setUser] = useState("");
  const [pending, setPending] = useState(false);
  const free = (s.company?.staff ?? []).filter((p) => p.desktop === null);
  const problem = s.limits.add_problem;
  async function onAdd() {
    setPending(true);
    try {
      const job = await addDesktop(user);
      onStarted(job.startedAt);
      setUser("");
    } catch (err) {
      toast.error(errorText(err, "Failed to add the desktop"));
    } finally {
      setPending(false);
    }
  }
  return (
    <Group
      title="Add desktop"
      note={s.hyperv ? "Assign a private Windows desktop to a staff member. Grommunio allows five logins including managers. New profiles need Outlook sign-in." : `A new Windows desktop for one of the active company's staff: ${gb(s.limits.desktop_ram_mb)} RAM, ${s.limits.desktop_cpus} CPUs, a linked clone of the golden image.`}
    >
      {!s.company ? (
        <p className="text-sm text-muted-foreground">No active company. Activate one on the Companies tab first.</p>
      ) : free.length === 0 ? (
        <p className="text-sm text-muted-foreground">Everyone at {s.company.slug} already has a desktop.</p>
      ) : (
        <div className="space-y-3">
          <div className="flex flex-wrap items-end gap-2">
            <div className="w-72 max-w-full">
              <Label htmlFor="infra-user">Person</Label>
              <Select value={user} onValueChange={setUser}>
                <SelectTrigger id="infra-user" className="w-full">
                  <SelectValue placeholder="Choose staff" />
                </SelectTrigger>
                <SelectContent>
                  {free.map((p) => (
                    <SelectItem key={p.user} value={p.user}>
                      {p.name || p.user}
                      <span className="text-muted-foreground"> · {p.role || p.user}</span>
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
            <Button type="button" disabled={locked || pending || !user || problem !== null} onClick={onAdd}>
              <Plus className="size-3.5" aria-hidden="true" />
              {pending ? "Starting…" : "Add desktop"}
            </Button>
          </div>
          {problem && <p className="text-sm text-muted-foreground">Does not fit: {problem}.</p>}
          {Object.keys(s.pending).length > 0 && (
            <p className="text-sm text-muted-foreground">
              Unfinished: {Object.entries(s.pending).map(([u, id]) => `${u} on ${id}`).join(", ")}. Add the same person again to resume.
            </p>
          )}
        </div>
      )}
    </Group>
  );
}

function Features({ s, locked, onStarted }: { s: InfraStatus; locked: boolean; onStarted: (at: number | null) => void }) {
  async function toggle(name: string, enabled: boolean) {
    try {
      const job = await setFeature(name, enabled);
      onStarted(job.startedAt);
    } catch (err) {
      toast.error(errorText(err, `Failed to switch ${name}`));
    }
  }
  return (
    <Group title="Add-ons" note={s.hyperv ? "Changes apply immediately. Mail stays on." : "Changes apply from the next run start. Mail is the range's backbone and stays on."}>
      <ul className="divide-y">
        {Object.entries(s.features).map(([name, f]) => (
          <li key={name} className="flex items-center gap-4 py-2.5 first:pt-0">
            <Switch
              id={`feature-${name}`}
              checked={f.enabled}
              disabled={locked || f.required || (!s.hyperv && !f.enabled && !f.reachable)}
              onCheckedChange={(v) => toggle(name, v)}
            />
            <label htmlFor={`feature-${name}`} className="w-24 text-sm font-medium">
              {FEATURE_LABEL[name] ?? name}
            </label>
            <span className="inline-flex min-w-0 items-center gap-2 text-xs text-muted-foreground">
              <span className={`size-2 shrink-0 rounded-full ${f.reachable ? "bg-live" : "bg-lost"}`} aria-hidden="true" />
              <span className="truncate">
                {f.reachable ? "reachable" : "unreachable"} · {f.detail}
              </span>
            </span>
          </li>
        ))}
      </ul>
    </Group>
  );
}

export function Infra() {
  const infra = useInfra();
  const jobState = useInfraJob();
  const job = jobState.data;
  const [started, setStarted] = useState<number | null>(null);
  useJobFinish(job, started);
  const data = infra.data;

  if (!data) {
    return <p className="text-sm text-muted-foreground">{infra.error ? `Infra status unavailable: ${infra.error}` : "Loading…"}</p>;
  }
  if (!data.configured) {
    return (
      <p className="rounded-md border px-4 py-3 text-sm text-muted-foreground">
        No lab script. Start the console with CONSOLE_INFRA_SCRIPT pointing at lab-infra.sh to manage desktops, VMs and add-ons.
      </p>
    );
  }
  const s = data.status;
  const busy = s?.busy ?? [];
  const locked = !data.enabled || Boolean(job?.active) || busy.length > 0;
  return (
    <div>
      {!data.enabled && (
        <p className="mb-4 rounded-md border px-4 py-3 text-sm text-muted-foreground">
          This console is read only. Start it with CONSOLE_RUN_CONTROL=1 or CONSOLE_RUN_SCRIPT to change the lab.
        </p>
      )}
      {data.error && (
        <p role="alert" className="mb-4 rounded-md border border-lost/40 bg-lost/10 px-3 py-2 text-xs">
          {data.error}
        </p>
      )}
      {busy.length > 0 && !job?.active && (
        <p className="mb-4 text-sm text-muted-foreground">Changes wait until the range is idle: {busy[0]}</p>
      )}
      {job?.kind && (
        <div className="mb-4">
          <JobPanel job={job} />
        </div>
      )}
      {s && (
        <>
          <Host s={s} />
          <Machines s={s} locked={locked} onStarted={setStarted} />
          <AddDesktop s={s} locked={locked} onStarted={setStarted} />
          <Features s={s} locked={locked} onStarted={setStarted} />
        </>
      )}
    </div>
  );
}
