import { motion } from "motion/react"

import { cn } from "@/lib/utils"

/** A thin animated meter; `value` is 0–100. Decorative: the caller states the numbers in text. */
export function ProgressBar({ value, tone = "bg-primary", className }: { value: number; tone?: string; className?: string }) {
  return (
    <div className={cn("h-1.5 overflow-hidden rounded-full bg-muted", className)} aria-hidden="true">
      <motion.div
        className={cn("h-full rounded-full", tone)}
        initial={{ width: 0 }}
        animate={{ width: `${Math.min(100, Math.max(0, value))}%` }}
        transition={{ duration: 0.6, ease: "easeOut" }}
      />
    </div>
  )
}
