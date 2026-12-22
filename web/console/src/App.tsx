import { useEffect, useRef, useState } from "react"
import { Pause, Play } from "lucide-react"
import { motion } from "motion/react"
import { toast } from "sonner"

import { Button } from "@/components/ui/button"
import { Skeleton } from "@/components/ui/skeleton"
import { Feed } from "@/components/feed"
import { type Interaction, type Vm, useInteractions, useNow, useVms } from "@/lib/feeds"
import { cn } from "@/lib/utils"
import {
  type Catalog,
  type RunPersona,
  type RunPhase,
  currentActivity,
  personLink,
  personaStatus,
  useDaybook,
  useRun
} from "@/lib/console"

function useFocused(): string | null {
  const read = () => {
    const m = /^#\/vm\/(.+)$/.exec(window.location.hash)
    try {
      return m ? decodeURIComponent(m[1]) : null
    } catch {
      return null
    }
  }
  const [focused, setFocused] = useState(read)
  useEffect(() => {
    const on = () => setFocused(read())
    window.addEventListener("hashchange", on)
    return () => window.removeEventListener("hashchange", on)
  }, [])
  return focused
}

const HIGHLIGHT_MS = 10_000
const KIND_LABEL: Record<Interaction["kind"], string> = {
  mail: "mailed",
  reply: "replied to",
  invite: "invited",
  chat: "messaged",
  file: "shared a file with",
  request: "asked",
  request_done: "delivered a request for"
}

function useInteractionAlerts(now: number, vmOf: (user: string) => string): Set<string> {
  const seen = useRef<Set<string> | null>(null)
  const [lit, setLit] = useState<Record<string, number>>({})
  useInteractions((list) => {
    if (seen.current === null) {
      seen.current = new Set(list.map((i) => i.id))
      return
    }
    const fresh = list.filter((i) => !seen.current!.has(i.id))
    if (!fresh.length) return
    for (const i of fresh) seen.current.add(i.id)
    const until = Date.now() + HIGHLIGHT_MS
    setLit((l) => ({
      ...l,
      ...Object.fromEntries(
        fresh.flatMap((i) => [
          [vmOf(i.from), until],
          [vmOf(i.to), until]
        ])
      )
    }))
    for (const i of fresh) {
      toast(`${i.from} ${KIND_LABEL[i.kind]} ${i.to}`, {
        description: [i.label, i.logical && `at ${i.logical.replace("T", " ")}`].filter(Boolean).join(" · "),
        duration: HIGHLIGHT_MS
      })
    }
  })
  return new Set(Object.keys(lit).filter((vm) => lit[vm] > now))
}

function doing(persona: RunPersona | undefined, phase: RunPhase | undefined): string | null {
  if (!persona) return null
  if (phase === "running" && persona.status === "running") return currentActivity(persona.detail) ?? "Working"
  return personaStatus(persona, phase)
}

/** The simulated time this persona has reached; each one works through the day at their own pace. */
function PersonaClock({ date, user }: { date: string; user: string }) {
  const { data } = useDaybook(date, user)
  const time = data?.events?.findLast((e) => e.logical?.includes("T"))?.logical?.slice(11, 16)
  if (!time) return null
  return (
    <time dateTime={`${date}T${time}`} title={`Simulated time on ${date}`} className="text-2xl font-medium tabular-nums">
      {time}
    </time>
  )
}

interface Origin {
  name: string
  x: number
  y: number
  scale: number
}

export default function LiveMonitor({ catalog }: { catalog: Catalog | null }) {
  const vmOf = (user: string) => catalog?.desktops?.[user] ?? `ludius-${user}`
  const { vms, error, loaded } = useVms()
  const now = useNow()
  const run = useRun().data
  const lit = useInteractionAlerts(now, vmOf)
  const [paused, setPaused] = useState(false)
  const [origin, setOrigin] = useState<Origin | null>(null)
  const stage = useRef<HTMLDivElement>(null)
  const focused = useFocused()

  const roster: Vm[] = [...vms]
  for (const person of catalog?.people ?? []) {
    const name = vmOf(person.user)
    if (!roster.some((vm) => vm.name === name)) roster.push({ name, state: "other", width: 1920, height: 1080 })
  }
  const personOf = (vm: Vm) => catalog?.people?.find((p) => vmOf(p.user) === vm.name)
  const personaOf = (vm: Vm) => run?.personas?.find((p) => vmOf(p.user) === vm.name)
  const vm = focused
    ? roster.find((v) => v.name === focused)
    : (roster.find((v) => v.state === "running") ?? roster[0])
  const person = vm && personOf(vm)
  const persona = vm && personaOf(vm)
  const activity = vm?.state === "running" ? doing(persona, run?.phase) : null

  // The large screen grows out of the thumbnail that was picked.
  function pick(name: string, thumbnail: HTMLElement) {
    const to = stage.current?.getBoundingClientRect()
    const from = thumbnail.querySelector(".desktop-screen")?.getBoundingClientRect()
    if (!to?.width || !from) return setOrigin(null)
    setOrigin({
      name,
      x: from.x - to.x,
      y: from.y - to.y,
      scale: from.width / to.width
    })
  }
  const from = origin && origin.name === vm?.name ? origin : null

  return (
    <div className="flex flex-col gap-4">
      {error && (
        <p role="alert" className="rounded-md border border-lost/40 bg-lost/10 px-4 py-3 text-sm">
          Can't reach the host agent ({error}). Check that ludius-host-agent is running; retrying every 5 s.
        </p>
      )}
      <div className="flex flex-col gap-6 lg:flex-row lg:justify-center">
        <section aria-label="Selected desktop" className="min-w-0 flex-1 lg:max-w-[calc((100svh-11rem)*16/9)]">
          <div ref={stage} className="relative z-10">
            {vm ? (
              <motion.div
                key={vm.name}
                initial={from ? { x: from.x, y: from.y, scale: from.scale } : false}
                animate={{ x: 0, y: 0, scale: 1 }}
                transition={{ duration: 0.34, ease: [0.2, 0.8, 0.2, 1] }}
                className="origin-top-left"
              >
                <Feed vm={vm} now={now} paused={paused} maxWidth={1280} large />
              </motion.div>
            ) : loaded ? (
              <div className="grid aspect-video place-items-center rounded-lg bg-muted p-6 text-center text-sm text-muted-foreground">
                {focused ? `There is no desktop called ${focused}. Pick another one.` : "No desktops yet. Add one under Infra."}
              </div>
            ) : (
              <Skeleton className="aspect-video w-full rounded-lg" />
            )}
          </div>
          {vm && (
            <div className="flex items-start justify-between gap-6 pt-4">
              <div className="min-w-0">
                <h1 className="truncate text-2xl leading-tight font-semibold tracking-tight">
                  {person ? (
                    <a href={personLink(person.user)} className="hover:underline">
                      {person.name}
                    </a>
                  ) : (
                    vm.name
                  )}
                </h1>
                <p className="mt-0.5 text-muted-foreground">{activity ?? person?.role ?? "Range workstation"}</p>
              </div>
              <div className="flex shrink-0 items-center gap-4">
                {person && run?.date && run.phase === "running" && (
                  <PersonaClock key={person.user} date={run.date} user={person.user} />
                )}
                <Button variant="secondary" onClick={() => setPaused((p) => !p)} aria-pressed={paused}>
                  {paused ? <Play /> : <Pause />}
                  {paused ? "Resume" : "Pause"}
                </Button>
              </div>
            </div>
          )}
        </section>
        {roster.length > 1 && (
          <nav aria-label="Desktops" className="lg:w-72 lg:shrink-0">
            <ul className="flex gap-2 max-lg:-mx-4 max-lg:overflow-x-auto max-lg:px-4 max-lg:py-1 lg:max-h-[calc(100svh-6rem)] lg:flex-col lg:overflow-y-auto">
              {roster.map((v) => {
                const current = v.name === vm?.name
                return (
                  <li key={v.name} className="shrink-0 max-lg:w-44">
                    <a
                      href={`#/vm/${encodeURIComponent(v.name)}`}
                      aria-current={current ? "true" : undefined}
                      onClick={(e) => !current && pick(v.name, e.currentTarget)}
                      className={cn(
                        "group block rounded-lg p-1.5 transition-colors outline-none hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset",
                        current && "bg-muted",
                        lit.has(v.name) && "ring-2 ring-live ring-inset"
                      )}
                    >
                      <Feed vm={v} now={now} paused={paused} maxWidth={640} />
                      <span
                        className={cn(
                          "block truncate px-1 pt-2 pb-1 text-sm font-medium",
                          !current && "text-muted-foreground group-hover:text-foreground"
                        )}
                      >
                        {personOf(v)?.name ?? v.name}
                      </span>
                    </a>
                  </li>
                )
              })}
            </ul>
          </nav>
        )}
      </div>
    </div>
  )
}
