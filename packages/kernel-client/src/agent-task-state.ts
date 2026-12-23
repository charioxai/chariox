// MP-08 / MP-09 / MP-10 / MP-11 A12: compact home task projection, no authority policy.
import type { AgentTaskExecution, RuntimeSession } from "./kernel-types-session.js"

export function withAgentTaskUpdate(session: RuntimeSession, sessionId: string, task: AgentTaskExecution): RuntimeSession {
  if (!session || !task || typeof task !== "object" || Array.isArray(task)
    || session.id !== sessionId || task.room_id !== sessionId || typeof task.work_id !== "string" || !task.work_id
    || !Number.isSafeInteger(task.revision) || task.revision < 1
    || !Array.isArray(session.agents)
    || !session.agents.some(agent => agent?.id === task.agent_id)) return session
  const tasks = Array.isArray(session.agent_work) ? session.agent_work : []
  const previous = tasks.find(t => t.work_id === task.work_id)
  if (previous && previous.revision >= task.revision) return session
  return { ...session, agent_work: previous
    ? tasks.map(t => t.work_id === task.work_id ? task : t) : [...tasks, task] }
}
