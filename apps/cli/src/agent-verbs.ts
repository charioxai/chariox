import { runPrivilegedCommand } from "./privileged-command.js"
import { COMMANDS } from "./agent-command-table.js"
import { runAgentSettingsCommand } from "./agent-settings-command.js"
import { runAgentDeadlineCommand } from "./agent-deadline-command.js"
import { runAgentDeleteCommand } from "./agent-delete-command.js"
import { runAgentMessageCommand } from "./agent-message-command.js"
import { runAgentParentCommand } from "./agent-parent-command.js"
import { runAgentResumeCommand } from "./agent-resume-command.js"
import { runGoalCommand } from "./goal-command.js"
import { runAgentWaitCommand } from "./agent-wait-command.js"
import { runAccessCommand } from "./access-command.js"
import { runInteractionCommand } from "./interaction-command.js"
import { runKernelsCommand } from "./kernels-command.js"
import { runNotificationSubscriptionCommand } from "./notification-subscription-command.js"
import { runInboxCommand } from "./inbox-command.js"
import { runMachineCommand } from "./machine-command.js"
import { runAccountsCommand } from "./accounts-command.js"
import { runSkillsCliCommand } from "./skills-cli-command.js"
import { runSecretCommand } from "./secret-command.js"
import { runUsageCommand } from "./usage-command.js"
import { runAssistantCommand } from "./assistant-command.js"

/**
 * The verbs an outside agent calls: they print JSON over the kernel's unix socket and never
 * draw the TUI, so they run before the rendering stack loads (its module graph was most of
 * their start-up time).
 */
export const AGENT_VERB_NAMES = [...new Set(COMMANDS.map(({ name }) => name.split(" ", 1)[0]!))]

export async function runAgentVerb(argv: readonly string[]): Promise<boolean> {
  return (await runPrivilegedCommand(argv)) || (await runAgentSettingsCommand(argv)) || (await runAgentResumeCommand([...argv])) || (await runGoalCommand(argv)) || (await runAgentWaitCommand([...argv])) || (await runAgentParentCommand([...argv])) || (await runAgentDeleteCommand([...argv])) || (await runAgentMessageCommand([...argv])) || (await runAgentDeadlineCommand([...argv])) || (await runAccessCommand([...argv])) || (await runSecretCommand([...argv])) || (await runInteractionCommand([...argv])) || (await runInboxCommand(argv)) || (await runNotificationSubscriptionCommand([...argv])) || (await runMachineCommand([...argv])) || (await runAccountsCommand([...argv])) || (await runSkillsCliCommand(argv)) || (await runUsageCommand([...argv])) || (await runAssistantCommand(argv)) || (await runKernelsCommand([...argv]))
}
