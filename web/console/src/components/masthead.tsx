import { useContext, type ReactNode } from "react"
import { createPortal } from "react-dom"
import { motion } from "motion/react"

import { MastheadSlot } from "@/lib/masthead"

/** A page's title, one line of context and its controls, shown under the navigation. */
export function Masthead({
  title,
  media,
  actions,
  below,
  children,
}: {
  title: ReactNode
  media?: ReactNode
  actions?: ReactNode
  below?: ReactNode
  children?: ReactNode
}) {
  const slot = useContext(MastheadSlot)
  if (!slot) return null
  return createPortal(
    <motion.div
      initial={{ opacity: 0 }}
      animate={{ opacity: 1 }}
      transition={{ duration: 0.18, ease: "easeOut" }}
      className="py-6"
    >
      <div className="flex flex-wrap items-end justify-between gap-x-10 gap-y-5">
        <div className="flex min-w-0 items-center gap-5">
          {media}
          <div className="min-w-0">
            <h1 className="text-3xl leading-tight font-semibold tracking-tight text-balance">
              {title}
            </h1>
            {children && <div className="mt-1.5 max-w-prose text-sm text-muted-foreground tabular-nums">{children}</div>}
          </div>
        </div>
        {actions}
      </div>
      {below}
    </motion.div>,
    slot,
  )
}
