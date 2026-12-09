import "@fontsource-variable/inter"
import "@fontsource/commit-mono/400.css"
import "@fontsource/commit-mono/600.css"
import { NuqsAdapter } from "nuqs/adapters/react"
import { StrictMode } from "react"
import { createRoot } from "react-dom/client"
import { App } from "./App"
import "./index.css"
import { RunsProvider } from "./store"

const rootEl = document.getElementById("root")
if (rootEl) {
  createRoot(rootEl).render(
    <StrictMode>
      <NuqsAdapter>
        <RunsProvider>
          <App />
        </RunsProvider>
      </NuqsAdapter>
    </StrictMode>,
  )
}
