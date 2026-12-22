import { Monitor, MonitorOff, PictureInPicture2, Unplug } from "lucide-react"
import { useEffect, useRef, useState } from "react"

import { Button } from "@/components/ui/button"
import { cn } from "@/lib/utils"
import { STALE_MS, age, frameWidth, useStream, type Vm } from "@/lib/feeds"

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
}: {
  vm: Vm
  now: number
  paused: boolean
  maxWidth: number
  large?: boolean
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
  const [seeded, setSeeded] = useState(false)
  // The large view starts from its thumbnail's picture until its own first frame arrives.
  useEffect(() => {
    const c = canvas.current
    const seed = large && document.querySelector<HTMLCanvasElement>(`canvas[data-thumbnail="${CSS.escape(vm.name)}"]`)
    if (!c || !seed || seed.dataset.shown !== "true") return
    c.width = seed.width
    c.height = seed.height
    c.getContext("2d")?.drawImage(seed, 0, 0)
    setSeeded(true)
  }, [large, vm.name])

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
  const frame = useStream(vm.name, width, running && !paused, canvas, pip)
  const h = health(vm, frame.at, frame.error, now)
  const shown = running && (frame.at !== null || seeded)
  const Empty = !running ? MonitorOff : h === "lost" ? Unplug : Monitor
  const ratio = vm.width && vm.height ? `${vm.width} / ${vm.height}` : "16 / 9"

  return (
    <figure className="desktop-feed min-w-0">
      <div
        ref={box}
        className={cn(
          "desktop-screen relative overflow-hidden ring-1 ring-border",
          large ? "group/screen rounded-lg" : "rounded-md",
          shown ? "bg-black" : "bg-muted",
        )}
        style={{ aspectRatio: ratio }}
      >
        <canvas
          ref={canvas}
          data-shown={shown}
          data-thumbnail={large ? undefined : vm.name}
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
            <span className={cn(!large && "sr-only")}>
            {!running
              ? `${STATE_LABEL[vm.state]}: no desktop to show`
              : h === "lost"
                ? `Feed lost${frame.error ? `: ${frame.error}` : ""}`
                : "Waiting for the first frame"}
            </span>
            </div>
          </div>
        )}
        {shown && (paused || h === "stale") && (
          <span className="absolute top-2 left-2 rounded-md bg-black/75 px-2 py-1 text-xs font-medium text-white tabular-nums">
            {paused ? "Paused" : `Last frame ${age(frame.at, now, frame.fps)}`}
          </span>
        )}
        {large && document.pictureInPictureEnabled && (
          <Button
            variant="secondary"
            size="icon"
            className="absolute top-3 right-3 opacity-0 group-hover/screen:opacity-100 focus-visible:opacity-100 aria-pressed:opacity-100"
            disabled={!shown}
            onClick={() => void togglePip()}
            aria-pressed={pip}
            aria-label={pip ? "Close picture-in-picture" : "Open in picture-in-picture"}
            title={pip ? "Close picture-in-picture" : "Picture-in-picture"}
          >
            <PictureInPicture2 />
          </Button>
        )}
      </div>
    </figure>
  )
}
