// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useEffect, useRef, useState, type ReactNode } from "react"
import { ToolbarButton } from "../design-system/ToolbarButton.js"

// The phone shell observes this button expanding and presents its own Wi-Fi
// panel. Only the open gesture crosses the boundary, never network or Vault data.
export const LocalWifiButton = memo(function LocalWifiButton({ quick, className, label = "Wi-Fi", children }: { quick?: boolean; className?: string; label?: string; children: ReactNode }) {
  const button = useRef<HTMLButtonElement>(null)
  const [state, setState] = useState<"closed" | "opening" | "failed">("closed")
  useEffect(() => {
    const view = button.current?.ownerDocument.defaultView
    if (!view || state !== "opening") return
    const opened = () => setState("closed")
    view.addEventListener("blur", opened)
    const timeout = view.setTimeout(() => setState("failed"), 3000)
    return () => {
      view.clearTimeout(timeout)
      view.removeEventListener("blur", opened)
    }
  }, [state])
  return <>
    <ToolbarButton ref={button} id={quick ? "chariox-wifi-quick" : "chariox-wifi-settings"}
      className={className ?? (quick ? "quick-tile" : "nav-row nav-row-primary")} label={label}
      data-settings-section={quick ? undefined : "wifi"} data-device-settings-section={quick ? undefined : "wifi"}
      data-phone-settings-section={quick ? undefined : "wifi"} aria-haspopup="dialog" aria-expanded={state === "opening"}
      onClick={() => setState("opening")}>{children}</ToolbarButton>
    {state === "failed" && <small role="alert">Wi-Fi settings didn’t open. Tap Wi-Fi to try again.</small>}
  </>
})
