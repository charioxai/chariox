// The frames of a page that has none, for tests of the page itself.
const nothing = () => ({ ops: [], sheetOps: [], resources: [], changed: [], opaque: [] });
export const NO_FRAMES = {
  first: async () => ({ opaque: [], records: [], ops: [], sheetOps: [], resources: [] }),
  attach: async () => [], drain: async () => nothing(), opaqueBoxes: async () => [], regionBoxes: async () => [],
  project: (_stream, source) => source, clear: stream => { stream.frames?.clear(); stream.frameSlots?.clear(); }, jobs: () => [], busy: () => false, has: () => false, hasPendingSheets: () => false,
};
