import { createContext } from "react"

/** The band under the navigation; pages render their title and controls into it. */
export const MastheadSlot = createContext<HTMLElement | null>(null)
