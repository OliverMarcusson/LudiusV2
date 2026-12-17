import { createContext, useContext } from "react"

export function initialDark() {
  try {
    const saved = localStorage.getItem("ludius-theme")
    return saved !== "light"
  } catch {
    return true
  }
}

document.documentElement.classList.toggle("dark", initialDark())

export const ThemeContext = createContext({ dark: initialDark(), toggle: () => {} })

export const useTheme = () => useContext(ThemeContext)
