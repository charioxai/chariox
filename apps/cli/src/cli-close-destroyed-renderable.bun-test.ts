import assert from "node:assert/strict"
import test from "node:test"
import { BoxRenderable, ScrollBoxRenderable, TextRenderable } from "@opentui/core"
import { createTestRenderer } from "@opentui/core/testing"

import { renderCliDialogOverlay } from "./cli-dialog-overlay.js"
import { renderCommandCenterOverlay } from "./command-center-renderer.js"
import { renderHistoryLoadingIndicator } from "./history-loading-renderer.js"
import { renderAgentInteractionStrips } from "./interaction-strip-renderer.js"
import { createKernelApprovalRenderer } from "./kernel-approval-renderer.js"
import { createAgentPaneTranscriptRenderController } from "./agent-pane-transcript-render-controller.js"

test("row 1520: add and insertBefore on a destroyed BoxRenderable after TextRenderable reuses its Yoga slot return -1 without aborting", async () => {
  for (let round = 0; round < 100; round += 1) {
    const harness = await createTestRenderer({})
    try {
      const boxes: BoxRenderable[] = []
      for (let i = 0; i < 8; i += 1) {
        const box = new BoxRenderable(harness.renderer, { id: `box-${round}-${i}` })
        harness.renderer.root.add(box)
        boxes.push(box)
      }
      for (const box of boxes) {
        box.destroy()
      }
      const texts: TextRenderable[] = []
      for (let i = 0; i < 16; i += 1) {
        texts.push(new TextRenderable(harness.renderer, { id: `txt-${round}-${i}`, content: "closing" }))
      }
      const child = new BoxRenderable(harness.renderer, { id: `child-${round}` })
      for (const box of boxes) {
        assert.equal(box.add(child), -1)
        assert.equal(box.insertBefore(child, texts[0]!), -1)
        assert.doesNotThrow(() => box.remove(child.id))
      }
    } finally {
      harness.renderer.destroy()
    }
  }
})

test("row 1520: imperative CLI renderers become no-ops after renderer.destroy() across 100 close cycles", async () => {
  for (let round = 0; round < 100; round += 1) {
    const harness = await createTestRenderer({})
    const loadingBox = new BoxRenderable(harness.renderer, { id: `load-${round}` })
    const cmdBox = new BoxRenderable(harness.renderer, { id: `cmd-${round}` })
    const stripBox = new BoxRenderable(harness.renderer, { id: `strip-${round}` })
    const overlayBox = new BoxRenderable(harness.renderer, { id: `overlay-${round}` })
    const approvalBanner = new BoxRenderable(harness.renderer, { id: `banner-${round}` })
    const approvalBox = new BoxRenderable(harness.renderer, { id: `approval-${round}` })
    const scrollbox = new ScrollBoxRenderable(harness.renderer, { id: `scroll-${round}` })
    harness.renderer.root.add(loadingBox)
    harness.renderer.root.add(cmdBox)
    harness.renderer.root.add(stripBox)
    harness.renderer.root.add(overlayBox)
    harness.renderer.root.add(approvalBanner)
    harness.renderer.root.add(approvalBox)
    harness.renderer.root.add(scrollbox)

    const approvalRenderer = createKernelApprovalRenderer(harness.renderer, {
      show() {},
      choose() {},
    })
    approvalRenderer.assignBanner(approvalBanner)
    approvalRenderer.assign(approvalBox)

    const transcriptController = createAgentPaneTranscriptRenderController({
      scrollboxes: new Map([["a1", scrollbox]]),
      entryRenderables: new Map(),
      emptyRenderables: new Map(),
      toolStates: new Map(),
      paneEntries: () => [],
      buildEmptyRenderable: () => new TextRenderable(harness.renderer, { content: "empty" }),
      buildEntryRenderable: () => ({
        entry: { id: "e1", role: "assistant", text: "hi" } as never,
        wrapper: new BoxRenderable(harness.renderer, { id: `wrap-${round}` }),
        update() {},
      }) as never,
      renderMode: () => "markdown",
      requestRenderable: () => {},
      clampScrollTop: () => 0,
      activeAgentIdsForSession: () => ["a1"],
    })

    // Close renderer (frees all Yoga nodes) then fire late UI updates as happens during exit sleep(25).
    harness.renderer.destroy()
    let assignedText: TextRenderable | undefined
    assert.doesNotThrow(() =>
      renderHistoryLoadingIndicator({
        box: loadingBox,
        text: undefined,
        loading: true,
        message: "still loading",
        renderer: harness.renderer,
        assignText: (value) => { assignedText = value },
      }),
    )
    assert.equal(assignedText, undefined)

    assert.doesNotThrow(() =>
      renderCommandCenterOverlay({
        box: cmdBox,
        renderer: harness.renderer,
        open: true,
        items: [{ id: "exit", label: "/exit", description: "Exit", kind: "command", value: "/exit" } as never],
        selectedIndex: 0,
        visibleRowCount: 5,
        promptHeight: 3,
        overlayFootprint: 4,
      }),
    )

    assert.doesNotThrow(() =>
      renderAgentInteractionStrips({
        renderer: harness.renderer,
        primaryBox: stripBox,
        auxiliaryBoxes: [],
        visibleAgents: [{ id: "a1" } as never],
        maxAgentsPerScreen: 1,
        focusedAgentId: "a1",
        activeInteractionForAgent: () => null,
        queuedPromptStripItemsForAgent: () => [],
        agentTriggerStripItemsForAgent: () => [],
        unconfirmedTriggerDeliveriesForAgent: () => [],
        machineApprovalLinesForAgent: () => ["Approval waiting"],
        selectedQueuedPromptIndexForAgent: () => -1,
        selectedChoiceIndex: () => 0,
        customReply: () => "",
        customEditing: () => false,
        onChooseInteraction: () => {},
        onEditCustomReply: () => {},
        onQueuedPromptAction: () => {},
        onTriggerAction: () => {},
      } as never),
    )

    assert.doesNotThrow(() =>
      renderCliDialogOverlay({
        overlayBox,
        renderer: harness.renderer,
        mode: "processes",
        dimensions: { width: 80, height: 24 },
        processLines: ["proc 1"],
        sessions: [],
        normalizeSessionBrowserIndex: (i: number) => i,
        terminalPairing: null,
        terminalPairingQrLines: [],
        hotkeySections: [],
        onDismiss: () => {},
      } as never),
    )

    assert.doesNotThrow(() =>
      approvalRenderer.render(
        {
          count: 1,
          criticalCount: 0,
          interaction: { id: "i1", title: "Approve", choices: [] } as never,
          open: true,
        } as never,
        { width: 80, height: 24 },
      ),
    )

    assert.doesNotThrow(() => transcriptController.rebuildPane("a1"))
  }
})
