import type { Conversation } from "./agent-trigger-client.js"

type PageState = Pick<Conversation, "online" | "enabled" | "takesVisitors">

/** Whether the page's message box is open. */
export const takesMessages = (page: PageState): boolean => page.online && page.enabled && page.takesVisitors

/** The one line that says why it is closed, for a visitor: the owner reads the reason in the trigger's menu. */
export function pageHint(page: PageState): string {
  if (!page.takesVisitors) return "This page takes no messages. Its owner sees why in the agent's HTTP trigger menu."
  return page.online ? "" : "Start the agent in Chariox, then retry."
}
