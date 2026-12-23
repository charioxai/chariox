// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The decoders of the window resources (window-resources.ts) behind one dynamic import: one entry point keeps the bundler from
// splitting the first-paint chunks it shares modules with into many small ones.
export { deviceAreaDecoders } from "../device/device-area-readers.js"
export { contactsListDecoder, contactsMarkDecoder } from "../contacts/contact-resources.js"
export { phoneHistoryDecoder } from "../phone/phone-history.js"
export { personSubscriptionsDecoder } from "../notification-center/notification-subscriptions.js"
export { storeAppDetailDecoder, storeCatalogDecoder } from "../app-store.js"
