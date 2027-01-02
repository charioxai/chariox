// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared desktop data table primitive: fixed <colgroup> column widths, clickable sortable headers
// with SVG indicators (zero textContent, zero horizontal shift), right-aligned tabular numbers,
// and consistent loading/empty states.
import { memo, useMemo, useState, type ReactNode, type RefObject } from "react"
import { OpenArea } from "../design-system/OpenArea.js"
import { Icon } from "./icon.js"
import { LoadingMark } from "./loading-mark.js"

export type SortDirection = "ascending" | "descending"
export type SortState = { readonly key: string; readonly direction: SortDirection } | null
export type SortScalar = string | number | null | undefined

export interface DataTableSort<Row> {
  readonly value?: (row: Row) => SortScalar
  readonly compare?: (a: Row, b: Row) => number
  /** When set alongside `compare`, rows where `missing(row)` is true stay at the bottom in both directions. */
  readonly missing?: (row: Row) => boolean
  readonly defaultDirection?: SortDirection
  readonly ariaLabel?: string
  readonly buttonProps?: Readonly<Record<string, string | boolean | undefined>>
}

export interface DataTableColumn<Row> {
  readonly key: string
  readonly label: string
  readonly srOnly?: boolean
  readonly ariaLabel?: string
  readonly width?: string
  readonly align?: "left" | "right"
  readonly numeric?: boolean
  readonly title?: string
  readonly sort?: DataTableSort<Row>
}

export function nextSort(current: SortState, key: string, defaultDirection: SortDirection = "ascending"): SortState {
  if (!current || current.key !== key) return { key, direction: defaultDirection }
  if (current.direction === defaultDirection) {
    return { key, direction: defaultDirection === "ascending" ? "descending" : "ascending" }
  }
  return null
}

const isMissing = (value: SortScalar): value is null | undefined =>
  value === null || value === undefined || (typeof value === "number" && Number.isNaN(value))

function compareScalars(a: SortScalar, b: SortScalar, direction: SortDirection): number {
  const aMissing = isMissing(a), bMissing = isMissing(b)
  if (aMissing && bMissing) return 0
  if (aMissing) return 1
  if (bMissing) return -1
  const base = typeof a === "number" && typeof b === "number"
    ? a - b
    : String(a).localeCompare(String(b), undefined, { numeric: true, sensitivity: "base" })
  return direction === "ascending" ? base : -base
}

export function sortRows<Row>(
  rows: readonly Row[],
  sort: SortState,
  columns: readonly DataTableColumn<Row>[],
  options?: { readonly pinGroup?: (row: Row) => number },
): readonly Row[] {
  if (!sort || rows.length <= 1) return rows
  const column = columns.find(candidate => candidate.key === sort.key)
  const spec = column?.sort
  if (!spec) return rows
  const indexed = rows.map((row, index) => ({ row, index }))
  indexed.sort((left, right) => {
    if (options?.pinGroup) {
      const groupDiff = options.pinGroup(left.row) - options.pinGroup(right.row)
      if (groupDiff !== 0) return groupDiff
    }
    if (spec.missing) {
      const leftMissing = spec.missing(left.row), rightMissing = spec.missing(right.row)
      if (leftMissing && rightMissing) return left.index - right.index
      if (leftMissing) return 1
      if (rightMissing) return -1
    }
    const diff = spec.compare
      ? (sort.direction === "ascending" ? spec.compare(left.row, right.row) : -spec.compare(left.row, right.row))
      : spec.value
        ? compareScalars(spec.value(left.row), spec.value(right.row), sort.direction)
        : 0
    return diff !== 0 ? diff : left.index - right.index
  })
  return indexed.map(entry => entry.row)
}

export interface DataTableScrollOptions {
  readonly className?: string
  readonly role?: string
  readonly ariaLabel?: string
  readonly tabIndex?: number
  readonly ref?: RefObject<HTMLDivElement | null>
  readonly props?: Readonly<Record<string, string | boolean | undefined>>
  readonly afterTable?: ReactNode
}

export interface DataTableProps<Row> {
  readonly columns: readonly DataTableColumn<Row>[]
  readonly rows: readonly Row[]
  readonly rowKey?: (row: Row, index: number) => string
  readonly renderRow: (row: Row, index: number, orderedRows: readonly Row[]) => ReactNode
  readonly sort?: SortState
  readonly defaultSort?: SortState
  readonly onSortChange?: (next: SortState) => void
  readonly presorted?: boolean
  readonly pinGroup?: (row: Row) => number
  readonly beforeRows?: ReactNode
  readonly afterRows?: ReactNode
  readonly footer?: ReactNode
  readonly tableRef?: RefObject<HTMLTableElement | null>
  readonly className?: string
  readonly inventory?: boolean
  readonly compact?: boolean
  readonly hasActions?: boolean
  readonly ariaLabel?: string
  readonly tableProps?: Readonly<Record<string, string | boolean | undefined>>
  readonly loading?: boolean
  readonly empty?: ReactNode
  readonly scroll?: DataTableScrollOptions
}

function DataTableImpl<Row>({
  columns,
  rows,
  renderRow,
  sort: controlledSort,
  defaultSort = null,
  onSortChange,
  presorted = false,
  pinGroup,
  beforeRows,
  afterRows,
  footer,
  tableRef,
  className,
  inventory = true,
  compact = false,
  hasActions = false,
  ariaLabel,
  tableProps,
  loading = false,
  empty,
  scroll,
}: DataTableProps<Row>) {
  const [uncontrolledSort, setUncontrolledSort] = useState<SortState>(defaultSort)
  const sort = controlledSort !== undefined ? controlledSort : uncontrolledSort
  const setSort = (next: SortState) => {
    if (controlledSort === undefined) setUncontrolledSort(next)
    onSortChange?.(next)
  }
  const ordered = useMemo(() => presorted ? rows : sortRows(rows, sort, columns, pinGroup ? { pinGroup } : undefined), [presorted, rows, sort, columns, pinGroup])
  const hasWidths = columns.some(column => column.width !== undefined)
  const tableClass = ["inventory-table", className].filter(Boolean).join(" ")

  const table = <table
    ref={tableRef}
    className={tableClass}
    data-data-table=""
    data-inventory-table={inventory ? "" : undefined}
    data-table-compact={compact ? "" : undefined}
    data-has-actions={hasActions ? "" : undefined}
    aria-label={ariaLabel}
    {...tableProps}
  >
    {hasWidths ? <colgroup>{columns.map(column => <col key={column.key} style={column.width ? { width: column.width } : undefined} />)}</colgroup> : null}
    <thead><tr>{columns.map(column => {
      const sortable = column.sort !== undefined
      const active = sortable && sort?.key === column.key ? sort.direction : null
      const defaultDir = column.sort?.defaultDirection ?? "ascending"
      return <th
        key={column.key}
        scope="col"
        title={column.title}
        aria-label={!column.label && column.ariaLabel ? column.ariaLabel : undefined}
        aria-sort={sortable ? (active ?? "none") : undefined}
        data-align={column.align === "right" ? "right" : undefined}
      >
        {sortable
          ? <OpenArea
              className="table-sort-button"
              aria-label={column.sort?.ariaLabel}
              aria-pressed={column.sort?.buttonProps && "data-sort-disk" in column.sort.buttonProps ? active !== null : undefined}
              onClick={() => setSort(nextSort(sort, column.key, defaultDir))}
              {...column.sort?.buttonProps}
            >
              <span>{column.label}</span>
              <Icon name="chevron" className="table-sort-icon" />
            </OpenArea>
          : column.srOnly
            ? <span className="sr-only">{column.label}</span>
            : column.label}
      </th>
    })}</tr></thead>
    <tbody>
      {beforeRows}
      {ordered.map((row, index) => renderRow(row, index, ordered))}
      {afterRows}
    </tbody>
    {footer ? <tfoot>{footer}</tfoot> : null}
  </table>

  const content = <>
    {table}
    {loading ? <LoadingMark /> : null}
    {!loading && rows.length === 0 ? empty : null}
    {scroll?.afterTable}
  </>

  if (!scroll) return content
  return <div
    ref={scroll.ref}
    className={["inventory-table-scroll", scroll.className].filter(Boolean).join(" ")}
    role={scroll.role}
    aria-label={scroll.ariaLabel}
    tabIndex={scroll.tabIndex}
    {...scroll.props}
  >
    {content}
  </div>
}

export const DataTable = memo(DataTableImpl) as typeof DataTableImpl
