// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useState } from "react"
import type { Navigator, NotificationSubscriptionRow, NotificationTraceTurn, OutlineKernel } from "@chariox/terminal-domain"
import { FeedSubscribe, type FeedContext } from "./feed-subscribe.js"
import { ActionButton } from "../../design-system/ActionButton.js"
import { SettingButton } from "../../design-system/SettingButton.js"
import { usePersonSubscriptions, type SubscriptionEntry } from "../data/use-person-subscriptions.js"
import { useFeedDeliveries } from "../notification-center/feed-delivery.js"

const title = "Software updates"
const description = "New versions and security warnings for your projects."
const publisher = "Developer tools · Chariox"

export type OpenFeedTurn = (entry: SubscriptionEntry, turn: NotificationTraceTurn) => void
type Subscription = { entry: SubscriptionEntry; row: NotificationSubscriptionRow; project: string }

function describe({ row, project }: Subscription) {
  const subject = row.source?.feed?.securityOnly ? "security warnings" : "updates and security warnings"
  const recipient = row.subscriberName ?? "the subscriber"
  return row.paused ? `${project}: ${subject} for ${recipient} are paused.` : `${project}: ${subject} go to ${recipient}.`
}

function LatestUpdates({ navigator, subscription, openTurn }: {
  navigator: Navigator
  subscription: Subscription
  openTurn?: OpenFeedTurn
}) {
  const { entry, row, project } = subscription
  const lines = useFeedDeliveries(navigator, entry, row)
  return <section className="store-detail-section">
    <p>{describe(subscription)}</p>
    <h3>Latest updates</h3>
    {!row.fired || lines?.length === 0 ? <p>Nothing yet.</p>
      : !lines && !entry.connected ? <p>Connect {entry.kernel.name} to see updates.</p>
      : !lines ? <p>Checking deliveries…</p>
      : lines.slice(0, 3).map(({ title, turn, atMs, occurrenceId }) => {
        const summary = <>{project}: {title} <time dateTime={new Date(atMs).toISOString()}>{new Date(atMs).toLocaleString()}</time></>
        return turn && openTurn
          ? <SettingButton key={occurrenceId} onClick={() => openTurn(entry, turn)}>{summary}</SettingButton>
          : <p key={occurrenceId}>{summary}</p>
      })}
  </section>
}

export function StoreFeeds({ navigator, kernels, machine, query, detail, inspect, openTurn, assistants, frontRoom }: FeedContext & {
  navigator: Navigator
  kernels: readonly OutlineKernel[]
  machine: OutlineKernel
  query: string
  detail: boolean
  inspect: () => void
  openTurn?: OpenFeedTurn
}) {
  const [showForm, setShowForm] = useState(false)
  const [subscribed, setSubscribed] = useState(false)
  const { entries, known } = usePersonSubscriptions(navigator, kernels, true)
  // The receiving agent can be elsewhere. Filter by the project machine.
  const subscriptions = entries.flatMap((entry): Subscription[] => {
    if (entry.line.kind !== "subscription") return []
    const { row } = entry.line
    const source = row.source
    if (source?.feed?.id !== "software_updates" || source.kernelId !== machine.id) return []
    const project = machine.projects.find(item => item.id === source.feed?.projectId)
    return [{ entry, row, project: project?.name ?? source.name }]
  })
  const first = subscriptions[0]
  const waiting = !first && !known
  const form = showForm && <FeedSubscribe navigator={navigator} machine={machine} kernels={kernels}
    assistants={assistants} frontRoom={frontRoom} close={() => setShowForm(false)}
    saved={() => { setShowForm(false); inspect() }} />
  if (detail) return <div className="store-detail" data-store-detail="software-updates">
    <div className="store-detail-top">
      <div className="store-detail-hero">
        <span className="store-detail-icon"><span className="store-card-monogram">S</span></span>
        <div className="store-detail-heading"><h2>{title}</h2><small className="store-detail-publisher">{publisher}</small></div>
      </div>
      <div className="store-action">
        <ActionButton kind="inverted" data-store-action="subscribe" disabled={waiting} onClick={() => setShowForm(true)}>{first ? "Add subscription" : "Subscribe"}</ActionButton>
      </div>
    </div>
    {form}
    {waiting ? <p>Waiting for subscriptions from your machines…</p>
      : first ? subscriptions.map(subscription => <LatestUpdates key={subscription.entry.key} navigator={navigator} subscription={subscription} openTurn={openTurn} />)
      : <>
        <section className="store-detail-section"><h3>Example of a new version</h3><p>Garden uses pine-kit 2.4.0. Version 2.4.1 is available.</p></section>
        <section className="store-detail-section"><h3>Example of a security warning</h3><p>A security warning affects pine-kit 2.4.0 in Garden. Version 2.4.1 fixes it.</p></section>
      </>}
    <p>Your machine checks for updates. Your list of libraries stays on it.</p>
  </div>

  const search = [title, description, publisher, ...subscriptions.map(describe)].join(" ").toLowerCase()
  const matches = query.trim().toLowerCase().split(/\s+/).every(word => search.includes(word))
  return <>
    <div className="store-filters" role="group" aria-label="Filter Store Feeds">
      <button type="button" className="store-filter-chip" aria-pressed={!subscribed} data-store-filter="all" onClick={() => setSubscribed(false)}>All</button>
      <button type="button" className="store-filter-chip" aria-pressed={subscribed} data-store-filter="subscribed" onClick={() => setSubscribed(true)}>Subscribed</button>
    </div>
    {subscribed && !first ? <div className="store-empty"><p>{waiting ? "Waiting for subscriptions from your machines…" : `No subscriptions on ${machine.name} yet.`}</p></div>
      : !matches ? <div className="store-empty"><p>No matching Feeds found.</p></div>
      : <div className="store-grid" data-store-grid>
        <div className="store-card" data-store-card="software-updates" role="button" tabIndex={0} onClick={inspect}
          onKeyDown={event => {
            if (event.target === event.currentTarget && (event.key === "Enter" || event.key === " ")) {
              event.preventDefault()
              inspect()
            }
          }}>
          <span className="store-card-icon"><span className="store-card-monogram">S</span></span>
          <span className="store-card-meta">
            <span className="store-card-name">{title}</span>
            <small className="store-feed-summary">{first ? describe(first) : description}</small>
            <small className="store-card-sub">{publisher}</small>
          </span>
          <div className="store-action" data-widest="Subscribe">
            <ActionButton kind={first ? "secondary" : "inverted"} data-store-card-action={first ? "open" : "subscribe"}
              disabled={waiting} onClick={event => {
                event.stopPropagation()
                if (first) inspect()
                else setShowForm(true)
              }}>{first ? "Open" : "Subscribe"}</ActionButton>
          </div>
        </div>
      </div>}
    {form}
  </>
}
