import { render } from "@solidjs/web"
import { App } from "./App"
import { setupAgentTools } from "./lib/agent"
import "./styles/app.css"

const unregister = setupAgentTools()
if (import.meta.hot) {
  import.meta.hot.dispose(unregister)
}

const root = document.getElementById("root")
if (root) {
  render(() => <App />, root)
}
