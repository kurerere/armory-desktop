import { createAgent, registerTools } from "@ui-sdk/solid/agent"

export const appAgent = createAgent()

export function setupAgentTools(): () => void {
  const unregister = registerTools(appAgent, {
    allow: () => true,
  })
  return unregister
}
