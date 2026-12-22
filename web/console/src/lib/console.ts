import { usePolled } from "./feeds"

export interface Person {
  user: string
  name: string
  role: string
  department: string
  manager?: string
  hours?: string[]
  style?: string
  risk_profile?: string[]
  tz?: string
  typing_mean_ms?: string
  think_mean_s?: string
}
export interface Company {
  company: string
  city: string
  summary: string
  projects: string[]
  people: Person[]
  events: { date: string; what: string }[]
  history: { date: string; what: string }[]
  revised?: string
}
export interface Catalog {
  company: Company | null
  people: Person[] | null
  /** Desktop user -> VM name; company activation reuses desktops, so it need not be `ludius-<user>`. */
  desktops?: Record<string, string>
  index:{ date: string; user: string; source: "plans" | "days" }[]
  sources: { narrative: string; people: string; plans: string; days: string }
  latest:
    | {
        user: string
        date: string | null
        done: number | null
        abandoned: number | null
        next: PlanItem | null
        reacting?: PlanItem | null
      }[]
    | null
}
export interface PlanItem {
  at: string
  template: string
  context: string
  minutes?: string
  interrupt?: string
  handoff?: string
}
export interface DayEvent {
  event: string
  host_ms?: number
  logical?: string
  at?: string
  template?: string
  task?: string
  status?: string
  reason?: string
  subgoal?: string
  steps?: number
  by?: string
  clock?: string
}
type Ratio = [number, number] | null
export interface Daybook {
  evaluation?: {
    forensic?: {
      missing: string[]
      lostCoverage: string[] | null
      rate: number | null
      survival: boolean | null
      human: boolean | null
      auc: number | null
    } | null
    days: number
    repeats: Ratio
    duplicates: Ratio
    openings: Ratio
    review: number | null
    sentReview: boolean | null
    questions: Ratio
    timed: Ratio
    revisions: number
    blocked: string[]
    reasons: string[]
    objectives: Record<string, [number, number]>
    memory: {
      at: string
      open: number | null
      pending: number | null
      waiting: number | null
      ties: number | null
      channels: Record<string,string> | null
    } | null
    benchmark: {
      observe: number | null
      settle: number | null
      task: number | null
      usd: number | null
      priced: number | null
      responses: number | null
      missing: number | null
    } | null
  } | null
  date: string
  user: string
  plan: PlanItem[] | null
  events: DayEvent[] | null
  sources: { plan: string; recording: string }
}

function object(value: unknown): Record<string, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value)) throw new Error("Malformed console data")
  return value as Record<string, unknown>
}
const strings = (r: Record<string, unknown>, keys: string[]) => keys.every((k) => typeof r[k] === "string")
function parseCatalog(value: unknown): Catalog {
  const r = object(value)
  if (
    !Array.isArray(r.index) ||
    (r.people !== null && !Array.isArray(r.people))
  )
    throw new Error("Malformed console data")
  if (r.people?.some((p) => !strings(object(p), ["user", "name", "role", "department"])))
    throw new Error("Malformed people")
  if (r.company !== null) {
    const c = object(r.company)
    if (
      !strings(c, ["company", "city", "summary"]) ||
      ![c.projects, c.people, c.events, c.history].every(Array.isArray)
    )
      throw new Error("Malformed company story")
  }
  return r as unknown as Catalog
}
function parseDay(value: unknown): Daybook {
  const r = object(value)
  if (
    !strings(r, ["date", "user"]) ||
    (r.plan !== null && !Array.isArray(r.plan)) ||
    (r.events !== null && !Array.isArray(r.events))
  )
    throw new Error("Malformed daybook")
  return r as unknown as Daybook
}
export type RunPhase = "none" | "planning" | "preparing" | "running" | "finished" | "stopped" | "failed"
export interface RunPersona {
  user: string
  status: "waiting" | "running" | "done" | "failed" | "blocked" | "unplanned" | "stopped"
  detail?: string
  stage?: string
  stageAgeMs?: number
  items: number
  done: number
}
export function personaStatus(p: RunPersona, phase?: RunPhase): string {
  if (phase === "planning") {
    if (p.status === "done") return "Plan ready"
    if (p.status === "running") return "Planning"
  }
  if (phase === "preparing" && p.stage) {
    return "Preparing"
  }
  return ({ waiting: "Waiting", running: "Working", done: "Day finished", failed: "Day failed", blocked: "Blocked", unplanned: "No plan", stopped: "Stopped" })[p.status]
}
export interface RunStatus {
  phase: RunPhase
  day?: number
  date?: string
  ageMs?: number
  phaseAgeMs?: number
  clock?: { ms: number; offset: number } | null
  unplanned?: string[]
  plans?: number
  error?: string
  personas?: RunPersona[]
  ops?: RangeOps | null
}
export type OpStatus = "running" | "ok" | "failed"
/** The last infra/box/range-ops.sh run: pre-flight before a warp, or rollback after it. */
export interface RangeOps {
  kind: "preflight" | "rollback"
  at: number | null
  status: OpStatus
  summary: string
  steps: { step: string; status: OpStatus; detail: string }[]
}
const PHASES = ["none", "planning", "preparing", "running", "finished", "stopped", "failed"]
function parseRun(value: unknown): RunStatus {
  const r = object(value)
  if (typeof r.phase !== "string" || !PHASES.includes(r.phase) || (r.personas !== undefined && !Array.isArray(r.personas)) ||
    (r.ops != null && !Array.isArray(object(r.ops).steps)))
    throw new Error("Malformed run status")
  return r as unknown as RunStatus
}
export interface Template {
  task: string
  app: string
  capability?: string
  about: string
  params: string[]
  budget_minutes?: string
}
function parseTemplates(value: unknown): Template[] {
  const valid = (t: Record<string, unknown>) =>
    strings(t, ["task", "app", "about"]) &&
    Array.isArray(t.params) &&
    t.params.every((p) => typeof p === "string") &&
    ["capability", "budget_minutes"].every((k) => t[k] === undefined || typeof t[k] === "string")
  if (!Array.isArray(value) || !value.every((t) => valid(object(t)))) throw new Error("Malformed templates")
  return value as Template[]
}
export type ClockPacing = "compressed" | "realtime"
export type RunMode = "warp" | "live" | "production"
export interface RunStartOptions {
  mode: RunMode
  warp: boolean
  clock: ClockPacing
  start?: string
  days: number
  users: string[]
  social: number
  assist: boolean
  visual: boolean
  adaptive: boolean
  escalate: boolean
  decisionCap?: number | null
  llmCap?: number | null
  planAt?: string
  dayAt?: string
  timezone?: string
  today?: boolean
}
export interface RunControl {
  hyperv?: boolean
  enabled: boolean
  mode: string
  active: boolean
  kind: RunMode | "unwarp" | null
  stopping: boolean
  startedAt: number | null
  endedAt: number | null
  exitCode: number | null
  params: {
    mode?: RunMode
    warp?: boolean
    clock?: ClockPacing
    start?: string
    days?: number
    users?: string[]
    social?: number
    assist?: boolean
    visual?: boolean
    adaptive?: boolean
    escalate?: boolean
    decisionCap?: number | null
    llmCap?: number | null
    planAt?: string | null
    dayAt?: string | null
    timezone?: string | null
    today?: boolean
  } | null
  error: string | null
  today: string
  defaultStart: string
  logs: string[]
}
function parseRunControl(value: unknown): RunControl {
  const r = object(value)
  if (typeof r.enabled !== "boolean" || typeof r.active !== "boolean" || !Array.isArray(r.logs))
    throw new Error("Malformed run control")
  return r as unknown as RunControl
}
export async function postJson<T>(path: string, body: unknown, parse: (data: unknown) => T): Promise<T> {
  const response = await fetch(path, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body ?? {})
  })
  const text = await response.text()
  let parsed: unknown = null
  try {
    parsed = text ? JSON.parse(text) : null
  } catch {
    // plain text error body
  }
  if (!response.ok) {
    const p = parsed && typeof parsed === "object" ? (parsed as Record<string, unknown>) : null
    const detail = typeof p?.detail === "string" ? p.detail : typeof p?.error === "string" ? p.error : text || `HTTP ${response.status}`
    throw new Error(detail)
  }
  return parse(parsed)
}
const postControl = (path: string, body?: unknown) => postJson(path, body, parseRunControl)
export const startRun = (options: RunStartOptions) =>
  postControl("/api/runs/start", options)
export const stopRun = () => postControl("/api/runs/stop")
export const unwarpClocks = () => postControl("/api/runs/unwarp")
export const useRunControl = () => usePolled("/api/runs/control", parseRunControl, 2000)
export const useTemplates = () => usePolled("/api/templates", parseTemplates, 60_000)
export const useRun = () => usePolled("/api/run", parseRun, 3000)
export const useCatalog = () => usePolled("/api/console", parseCatalog, 15_000)
export const useDaybook = (date: string, user: string) =>
  usePolled(`/api/daybook/${encodeURIComponent(date)}/${encodeURIComponent(user)}`, parseDay, 5000)
export const dayLink = (date: string, user: string) =>
  `#/daybook/${encodeURIComponent(date)}/${encodeURIComponent(user)}`
export const personLink = (user: string) => `#/people/${encodeURIComponent(user)}`
export const humanize = (name: string) => name.replaceAll("_", " ")
const activities: Record<string, string> = {
  break: "Take a break",
  chat_direct_message: "Send a chat message to a colleague",
  chat_post_message: "Post in a chat channel",
  chat_read_channel: "Read a chat channel",
  chat_read_messages: "Read chat messages from a colleague",
  edge_desk_create: "Open a work desk request",
  edge_desk_pdf: "Review a work desk document",
  edge_desk_print: "Print a work desk document",
  edge_desk_update: "Update a work desk request",
  edge_download_file: "Download a file from the intranet",
  edge_web_lookup: "Look up information on the web",
  excel_add_rows: "Add rows to an Excel workbook",
  excel_add_total: "Add a total to an Excel table",
  excel_filter_table: "Filter an Excel table",
  excel_import_csv: "Turn a downloaded CSV into a workbook",
  excel_new_workbook: "Create an Excel workbook",
  excel_sort_table: "Sort an Excel table",
  explorer_copy_to_share: "Copy a file to a team share",
  explorer_extract_zip: "Unpack a ZIP archive",
  explorer_file_download: "Tidy up Downloads",
  explorer_find_old_file: "Find an old file",
  explorer_new_folder: "Create a folder",
  explorer_recycle_download: "Clean up an old download",
  explorer_recycle_file: "Recycle an old file",
  explorer_rename_move: "Rename and move a file",
  explorer_zip_file: "Pack a file into a ZIP archive",
  notepad_write_note: "Write a note in Notepad",
  outlook_answer_invite: "Answer a meeting invitation",
  outlook_archive_mail: "Archive old emails",
  outlook_delete_mail: "Delete old emails",
  outlook_file_mail: "File an email into a folder",
  outlook_forward_mail: "Forward an email",
  outlook_read_mail: "Read an email",
  outlook_reply_all_mail: "Reply to all on an email",
  outlook_reply_mail: "Reply to an email",
  outlook_save_attachment: "Save an email attachment",
  outlook_search_mail: "Search for an email",
  outlook_send_attachment: "Send a file by email",
  outlook_send_invite: "Send a meeting invitation",
  outlook_send_mail: "Send an email",
  outlook_send_mail_cc: "Send an email with Cc",
  paint_quick_sketch: "Draw a sketch in Paint",
  powerpoint_short_deck: "Create a PowerPoint presentation",
  powershell_admin_check: "Check system health in PowerShell",
  word_comment_document: "Comment on a Word document",
  word_edit_document: "Edit a Word document",
  word_export_pdf: "Export a Word document as PDF",
  word_revise_and_mail: "Revise a Word document and email it",
  word_save_as_copy: "Save a copy of a Word document",
  word_short_document: "Write a Word document",
  wordpad_formatted_note: "Write a formatted note in WordPad"
}
export const activityName = (name: string) => activities[name] ?? "Other activity"
const ing = (verb: string) => (verb.endsWith("e") ? verb.slice(0, -1) : verb) + "ing"
/** What a running persona is on, from its "template step" detail: "Read an email" becomes "Reading an email".
 *  "Rename and move a file" has two verbs, so a word after "and" changes too. */
export function currentActivity(detail: string | undefined): string | null {
  const name = activities[detail?.split(" ")[0] ?? ""]
  return name ? name.replace(/^\w+|(?<= and )\w+/g, ing) : null
}

export function latestDay(catalog: Catalog, user: string): string | undefined {
  const recorded = catalog.latest?.find((d) => d.user === user)?.date
  if (recorded) return recorded
  return catalog.index
    .filter((i) => i.user === user)
    .map((i) => i.date)
    .sort()
    .at(-1)
}

export function itemRecord(item: PlanItem, events: DayEvent[] | null) {
  const matches = (e: DayEvent) => e.at === item.at && e.template === item.template
  const ends = events?.filter((e) => e.event === "item_end" && matches(e)) ?? []
  const start = events?.findLastIndex((e) => e.event === "item_start" && matches(e)) ?? -1
  const end = events?.findLastIndex((e) => e.event === "item_end" && matches(e)) ?? -1
  return {
    status:
      start > end ? "unfinished" : (ends.at(-1)?.status ?? (events === null ? "unknown" : "unrecorded")),
    attempts: ends.length,
    start,
    end: end >= start ? end : -1
  }
}

export function currentRun(events: DayEvent[] | null): DayEvent[] | null {
  const start = events?.findLastIndex((e) => e.event === "day_start") ?? -1
  return events?.slice(Math.max(0, start)) ?? null
}

export interface CompanySummary {
  slug: string
  company: string
  city: string
  industry: string
  staff: number
  logo: string | null
  created: string
  active: boolean
}
export interface CompanyStaff {
  user: string
  name: string
  role: string
  department: string
  hours?: unknown
  style?: string
  tz?: string
}
export interface CompanyDetail {
  meta: {
    slug: string
    created: string
    model?: string
    brief?: Record<string, unknown>
  }
  narrative: {
    company: string
    city: string
    summary: string
    projects: string[]
    people: { user: string; name: string; role: string; department: string; manager?: string }[]
    events: { date: string; what: string }[]
  }
  staff: CompanyStaff[]
  active: boolean
  history: string[]
  images: CompanyImages
}
/** The logo and portrait URLs that exist; `missing` lists the files (company.logo, <user>.image) still to generate. */
export interface CompanyImages {
  logo: string | null
  portraits: Record<string, string>
  missing: string[]
}
export type CompanyJobKind = "new" | "staff" | "images" | "activate" | "remove"
export interface CompanyJob {
  enabled: boolean
  active: boolean
  kind: CompanyJobKind | null
  slug: string | null
  startedAt: number | null
  endedAt: number | null
  exitCode: number | null
  error: string | null
  result: Record<string, unknown> | null
  logs: string[]
}
function parseCompanies(value: unknown): CompanySummary[] {
  if (!Array.isArray(value) || !value.every((c) => strings(object(c), ["slug", "company"]))) throw new Error("Malformed company list")
  return value as CompanySummary[]
}
function parseCompany(value: unknown): CompanyDetail {
  const r = object(value)
  const n = object(r.narrative)
  if (!strings(object(r.meta), ["slug"]) || !strings(n, ["company"]) || !Array.isArray(r.staff) || !Array.isArray(r.history))
    throw new Error("Malformed company")
  if (!r.staff.every((p) => strings(object(p), ["user", "name"])) || !Array.isArray(n.people)) throw new Error("Malformed company staff")
  n.projects ??= []
  n.events ??= []
  r.images ??= { logo: null, portraits: {}, missing: [] }
  return r as unknown as CompanyDetail
}
function parseCompanyJob(value: unknown): CompanyJob {
  const r = object(value)
  if (typeof r.enabled !== "boolean" || typeof r.active !== "boolean" || !Array.isArray(r.logs))
    throw new Error("Malformed company job")
  return r as unknown as CompanyJob
}
export const useCompanies = () => usePolled("/api/companies", parseCompanies, 5000)
export const useCompanyJob = () => usePolled("/api/companies/job", parseCompanyJob, 1500)
export const useCompany = (slug: string) =>
  usePolled(`/api/companies/${encodeURIComponent(slug)}`, parseCompany, 5000)
export const companyLink = (slug: string) => `#/companies/${encodeURIComponent(slug)}`
export interface NewCompanyOptions {
  name?: string
  industry?: string
  city?: string
  country?: string
  size?: number
  departments?: string[]
  notes?: string
  seed?: number
}
const postCompany = (path: string, body: unknown) => postJson(path, body, parseCompanyJob)
export const generateCompany = (options: NewCompanyOptions) => postCompany("/api/companies/new", options)
export const addCompanyStaff = (slug: string, count: number, roles?: string) =>
  postCompany(`/api/companies/${encodeURIComponent(slug)}/staff`, { count, roles })
export const generateCompanyImages = (slug: string, all = false) =>
  postCompany(`/api/companies/${encodeURIComponent(slug)}/images`, { all })
export const activateCompany = (slug: string, users: string[]) =>
  postCompany(`/api/companies/${encodeURIComponent(slug)}/activate`, { users })
export const removeCompany = (slug: string) => postCompany(`/api/companies/${encodeURIComponent(slug)}/remove`, {})
