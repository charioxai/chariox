// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// speculate only an attach encrypted to the last admitted key.
export type InitialRelayBinding = {
  readonly socket: Promise<WebSocket>
  readonly publicKey: string
  readonly admitted: Promise<boolean>
  readonly assertCurrent: () => void
}

export class BrowserKernelInitialRequest {
  private claimed = false
  private retired = false
  private open!: (socket: WebSocket) => void
  private confirm!: (publicKey: string) => void
  private rejectOpen!: (error: Error) => void
  private rejectConfirmation!: (error: Error) => void
  private readonly socket = new Promise<WebSocket>((resolve,reject) => { this.open=resolve;this.rejectOpen=reject })
  private readonly publicKey = new Promise<string>((resolve,reject) => { this.confirm=resolve;this.rejectConfirmation=reject })

  constructor(private readonly cachedKey: Promise<string | null>, private readonly current: () => void) {
    void this.socket.catch(() => {})
    void this.publicKey.catch(() => {})
  }

  async claim(request: unknown, connect: () => Promise<WebSocket>): Promise<InitialRelayBinding | null> {
    if(this.claimed || this.retired || !request || typeof request!=="object" || Object.keys(request).join()!=="AttachSessionView") return null
    this.claimed=true
    this.current()
    // Storage is overlapped with the normal connection, including local-carrier
    // selection. A missing key never delays that connection or changes admission.
    let connecting: Promise<WebSocket>
    try { connecting = connect() } catch (error) { connecting = Promise.reject(error) }
    void connecting.catch(error => this.fail(error instanceof Error?error:new Error(String(error))))
    const publicKey=await Promise.race([this.cachedKey.catch(() => null),this.publicKey.then(() => null,() => null)])
    if (this.retired || !publicKey) return null
    this.current()
    return {socket:this.socket,publicKey,admitted:this.publicKey.then(key=>key===publicKey),assertCurrent:this.current}
  }

  // One-time: only the first control handshake may carry the speculative attach. Later
  // handshakes (reconnect, authentication recovery) are ordinary and must not re-run its fence.
  admissionSent(socket: WebSocket): void { if(this.retired) return;this.current();this.open(socket) }
  admitted(socket: WebSocket, publicKey: string): void { if(this.retired) return;this.current();this.retired=true;this.open(socket);this.confirm(publicKey) }
  private fail(error: Error): void { this.retired=true;this.rejectOpen(error);this.rejectConfirmation(error) }
}
