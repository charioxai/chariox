// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
export function listRemoteMachinesRequest() {
  return { ListRemoteMachines: null }
}

export function listRemoteMachineKernelsRequest(machineRef: string) {
  return {
    ListRemoteMachineKernels: {
      machine_ref: machineRef,
    },
  }
}

export function approveRemoteMachineRequest(machineRef: string) {
  return {
    ApproveRemoteMachine: {
      machine_ref: machineRef,
    },
  }
}

export function forgetRemoteMachineRequest(machineRef: string) {
  return {
    ForgetRemoteMachine: {
      machine_ref: machineRef,
    },
  }
}

export function renameRemoteMachineRequest(machineRef: string, alias: string) {
  return {
    RenameRemoteMachine: {
      machine_ref: machineRef,
      alias,
    },
  }
}
