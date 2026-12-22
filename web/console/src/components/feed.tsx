import { Monitor, MonitorOff, PictureInPicture2, Unplug } from "lucide-react"
import { useCallback, useEffect, useRef, useState } from "react"

import { Button } from "@/components/ui/button"
import { ProgressBar } from "@/components/progress-bar"
import { cn } from "@/lib/utils"
import { STALE_MS, age, frameWidth, useStream, type Vm } from "@/lib/feeds"
import { personaStatus, type RunPersona } from "@/lib/console"

type Health = "live" | "stale" | "lost" | "idle"

function health(vm: Vm, at: number | null, error: string | null, now: number): Health {
  if (vm.state !== "running") return "idle"
  if (at === null) return error ? "lost" : "idle"
  const ms = now - at
  if (ms > STALE_MS * 3) return "lost"
  return ms > STALE_MS || error ? "stale" : "live"
}

const STATE_LABEL: Record<string, string> = {
  running: "Running",
  off: "Off",
  saved: "Saved",
  paused: "Paused",
  starting: "Starting",
  stopping: "Stopping",
  saving: "Saving",
  other: "Unknown",
}

export function Feed({
  vm,
  now,
  paused,
  maxWidth,
  large = false,
  persona,
}: {
  vm: Vm
  now: number
  paused: boolean
  maxWidth: number
  large?: boolean
  persona?: RunPersona
}) {
  const box = useRef<HTMLDivElement>(null)
  const [cssWidth, setCssWidth] = useState(0)
  useEffect(() => {
    const el = box.current
    if (!el) return
    const ro = new ResizeObserver(([e]) => setCssWidth(e.contentRect.width))
    ro.observe(el)
    return () => ro.disconnect()
  }, [])

  const canvas = useRef<HTMLCanvasElement>(null)
  const bar = useRef<HTMLDivElement>(null)
  const drain = useRef<Animation | null>(null)
  const onFrame = useCallback(() => {
    if (!bar.current || window.matchMedia("(prefers-reduced-motion: reduce)").matches) return
    drain.current?.cancel()
    drain.current = bar.current.animate([{ transform: "scaleX(1)" }, { transform: "scaleX(0)" }], {
      duration: STALE_MS,
      easing: "linear",
      fill: "forwards",
    })
  }, [])

  const video = useRef<HTMLVideoElement>(null)
  const [pip, setPip] = useState(false)
  const togglePip = async () => {
    const v = video.current
    if (!v || !canvas.current) return
    if (document.pictureInPictureElement === v) return void (await document.exitPictureInPicture())
    v.srcObject = canvas.current.captureStream(12)
    await v.play()
    await v.requestPictureInPicture()
  }
  useEffect(() => {
    const v = video.current
    if (!v) return
    const on = () => setPip(true)
    const off = () => setPip(false)
    v.addEventListener("enterpictureinpicture", on)
    v.addEventListener("leavepictureinpicture", off)
    return () => {
      v.removeEventListener("enterpictureinpicture", on)
      v.removeEventListener("leavepictureinpicture", off)
      if (document.pictureInPictureElement === v) void document.exitPictureInPicture()
    }
  }, [])

  const running = vm.state === "running"
  const width = cssWidth ? frameWidth(cssWidth, maxWidth) : 0
  const frame = useStream(vm.name, width, running && !paused, canvas, onFrame, pip)
  const h = health(vm, frame.at, frame.error, now)
  const shown = running && frame.at !== null
  const Empty = !running ? MonitorOff : h === "lost" ? Unplug : Monitor
  const ratio = vm.width && vm.height ? `${vm.width} / ${vm.height}` : "16 / 9"

  return (
    <figure className="desktop-feed flex min-w-0 flex-col gap-2">
      <div
        ref={box}
        className={cn(
          "desktop-screen relative overflow-hidden rounded-md ring-1 ring-border transition-shadow group-hover:ring-primary",
          shown ? "bg-black" : "bg-muted/60",
        )}
        style={{ aspectRatio: ratio }}
      >
        <canvas
          ref={canvas}
          role="img"
          aria-label={`Desktop of ${vm.name}`}
          className={cn("size-full object-contain", !shown && "invisible", h === "lost" && "opacity-40 grayscale")}
        />
        {large && (
          <video
            ref={video}
            muted
            playsInline
            aria-hidden
            className="pointer-events-none absolute size-px opacity-0"
          />
        )}
        {(!shown || h === "lost") && (
          <div className="absolute inset-0 grid place-items-center p-4 text-center text-sm text-muted-foreground">
            <div className={cn("flex flex-col items-center gap-2", h === "lost" && "rounded-md bg-card/90 px-4 py-3")}>
            <Empty className="size-6 opacity-70" strokeWidth={1.5} aria-hidden />
            {!running
              ? `${STATE_LABEL[vm.state]}: no desktop to show`
              : h === "lost"
                ? `Feed lost${frame.error ? `: ${frame.error}` : ""}`
                : "Waiting for the first frame"}
            </div>
          </div>
        )}
      </div>
      <div className="h-0.5 overflow-hidden rounded-full bg-border" aria-hidden>
        <div
          ref={bar}
          className={cn(
            "h-full origin-left",
            (!shown || paused) && "invisible",
            h === "live" && "bg-live",
            h === "stale" && "bg-stale",
            h === "lost" && "bg-lost",
          )}
        />
      </div>
      <figcaption className={cn("flex items-baseline justify-between gap-3", large ? "text-base" : "text-xs")}>
        <span className={cn("truncate", large ? "font-medium" : "text-xs text-muted-foreground")}>{vm.name}</span>
        <span className="flex shrink-0 items-baseline gap-3 text-muted-foreground tabular-nums">
          {running && vm.width > 0 && (
            <span>
              {vm.width}×{vm.height}
            </span>
          )}
          {large && document.pictureInPictureEnabled && (
            <Button
              variant="ghost"
              size="icon-sm"
              className="self-center"
              disabled={!shown}
              onClick={() => void togglePip()}
              aria-pressed={pip}
              aria-label={pip ? "Close picture-in-picture" : "Open in picture-in-picture"}
              title={pip ? "Close picture-in-picture" : "Picture-in-picture"}
            >
              <PictureInPicture2 />
            </Button>
          )}
          <span className="flex items-center gap-1.5">
            <span className={cn("size-2 self-center rounded-full", DOT[h])} aria-hidden />
            <span className={cn("tabular-nums", h === "lost" && "text-lost", h === "stale" && "text-stale")}>
              {!running ? STATE_LABEL[vm.state] : paused ? "Paused" : age(frame.at, now, frame.fps)}
            </span>
          </span>
        </span>
      </figcaption>
      {persona && (
        <div className="text-xs text-muted-foreground">
          <p className="flex justify-between gap-3 text-sm">
            <span className="font-medium text-foreground">{personaStatus(persona)}</span>
            {persona.items > 0 && <span className="tabular-nums">{persona.done} / {persona.items}</span>}
          </p>
          {persona.items > 0 && (
            <ProgressBar
              className="mt-1.5"
              value={(persona.done / persona.items) * 100}
              tone={["failed", "blocked", "unplanned"].includes(persona.status) ? "bg-lost" : undefined}
            />
          )}
          {persona.detail && !["done", "stopped"].includes(persona.status) && (
            <p className="mt-1.5 break-words">{persona.detail}</p>
          )}
        </div>
      )}
    </figure>
  )
}

const DOT: Record<Health, string> = {
  live: "bg-live",
  stale: "bg-stale",
  lost: "bg-lost",
  idle: "bg-muted-foreground/50",
}
