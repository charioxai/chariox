import assert from "node:assert/strict"
import fs from "node:fs"
import { test } from "node:test"
import { renderToStaticMarkup } from "react-dom/server"
import { AppConfirmationSummary } from "./app-confirmation-card.js"
import { notificationCenterStyles } from "./notification-center/notification-center-styles.js"
import { terminalOsStyles } from "./styles.js"

const chromePath = ["/opt/google/chrome/chrome", "/usr/bin/chromium", "/usr/bin/google-chrome"].find(path => fs.existsSync(path))

test("the values on a confirmation card start in one column, also beside a long label", { skip: chromePath ? false : "Chrome is not installed" }, async () => {
  const preview = [{ label: "To", value: "alice@example.test" }, { label: "A much longer label", value: "imap.example.test" }, { label: "Next", value: "Sign in" }]
  const confirmation = { installationId: "mail", appId: "com.chariox.mail", appName: "Mail", publisherId: "com.chariox", publisherName: "Chariox", actionName: "mail_send", groupName: "Send mail", labels: [], input: "{}", preview }
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath!, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  try {
    const page = await browser.newPage({ viewport: { width: 360, height: 400 } })
    for (const className of ["work-preview-rows", "center-card-preview"]) {
      await page.setContent(`<style>${terminalOsStyles}${notificationCenterStyles}</style><div class="terminal-os">${renderToStaticMarkup(<AppConfirmationSummary confirmation={confirmation} className={className} />)}</div>`)
      const lefts = await page.evaluate(() => [...document.querySelectorAll("dd")].map(value => value.getBoundingClientRect().left))
      assert.equal(lefts.length, 3)
      assert.equal(new Set(lefts).size, 1, `${className}: ${lefts.join(", ")}`)
    }
  } finally { await browser.close() }
})
