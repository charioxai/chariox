// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
export { respondToInteractionRequest, UNTIL_AGENT_EXITS, type AccessLifetime, type InteractionPasskeyProof } from "./interaction.js"
export function armDeploymentCredentialEnrollmentRequest(
  sessionId: string,
  attachmentId: string,
  agentId: string,
  enrollmentId: string,
  profileId: string,
  targetVersion: number,
) {
  return {
    ArmDeploymentCredentialEnrollment: {
      session_id: sessionId,
      attachment_id: attachmentId,
      agent_id: agentId,
      enrollment_id: enrollmentId,
      profile_id: profileId,
      target_version: targetVersion,
    },
  }
}
