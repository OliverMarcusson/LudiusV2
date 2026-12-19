import { usePolled } from "./feeds"
import { postJson } from "./console"

export interface InfraVm {
  vmid: number
  name: string
  server: boolean
  user: string | null
  state: string
  pid: number | null
  ram_mb: number | null
  rss_mb: number | null
  vcpus: number | null
  cpu_pct: number | null
  /** The running argv matches the lab's VM template (null when off). */
  template_ok: boolean | null
}
export interface InfraFeature {
  enabled: boolean
  required: boolean
  reachable: boolean
  detail: string
}
export interface InfraStatus {
  hyperv?: boolean
  host: {
    mem_total_mb: number
    mem_available_mb: number
    cpus: number
    load: number[]
    disk_free_gb: number
    disk_total_gb: number
    agent: boolean
  }
  vms: InfraVm[]
  company: { slug: string; staff: { user: string; name: string; role: string; department: string; desktop: number | null }[] } | null
  features: Record<string, InfraFeature>
  busy: string[]
  pending: Record<string, number>
  limits: { desktop_ram_mb: number; desktop_cpus: number; ram_headroom_mb: number; disk_min_gb: number; add_problem: string | null }
}
export interface Infra {
  configured: boolean
  enabled: boolean
  status: InfraStatus | null
  error: string | null
}
export interface InfraJob {
  enabled: boolean
  active: boolean
  kind: string | null
  target: string | null
  startedAt: number | null
  endedAt: number | null
  exitCode: number | null
  error: string | null
  result: Record<string, unknown> | null
  logs: string[]
}

const record = (v: unknown): Record<string, unknown> => {
  if (!v || typeof v !== "object" || Array.isArray(v)) throw new Error("Malformed infra response")
  return v as Record<string, unknown>
}
function parseInfra(value: unknown): Infra {
  const r = record(value)
  if (typeof r.configured !== "boolean" || typeof r.enabled !== "boolean") throw new Error("Malformed infra status")
  if (r.status !== null) {
    const s = record(r.status)
    if (!Array.isArray(s.vms) || !Array.isArray(s.busy)) throw new Error("Malformed infra status")
    record(s.host)
    record(s.features)
    record(s.limits)
  }
  return r as unknown as Infra
}
function parseInfraJob(value: unknown): InfraJob {
  const r = record(value)
  if (typeof r.enabled !== "boolean" || typeof r.active !== "boolean" || !Array.isArray(r.logs))
    throw new Error("Malformed infra job")
  return r as unknown as InfraJob
}

export const useInfra = () => usePolled("/api/infra", parseInfra, 5000)
export const useInfraJob = () => usePolled("/api/infra/job", parseInfraJob, 1500)
export const addDesktop = (user: string) => postJson("/api/infra/desktop/add", { user }, parseInfraJob)
export const removeDesktop = (vmid: number) => postJson("/api/infra/desktop/remove", { vmid }, parseInfraJob)
export type VmOp = "start" | "stop" | "restart"
export const vmPower = (op: VmOp, vmid: number) => postJson(`/api/infra/vm/${op}`, { vmid }, parseInfraJob)
export const setFeature = (name: string, enabled: boolean) => postJson("/api/infra/feature", { name, enabled }, parseInfraJob)
