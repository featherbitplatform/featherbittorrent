/**
 * The folder tree the Add dialog saves into.
 *
 * The server owns the filesystem, so this is not a browser of `/`. It starts at the first root
 * `roots()` named - the download folder the server adds to by itself - and it only ever asks `list()`
 * about a path a row handed it, which is how "only the folders the server allows" is enforced rather
 * than promised: there is no box to type a path into, so there is no path to type wrong. A folder is
 * listed the first time it is opened and not again while the dialog stays open, so a tree that grows
 * is a tree that asked once per folder, and a 403 shows the server's reason instead of a guess about
 * what was done wrong. `list()` answers the bare *names* of the folders inside a path
 * (`crates/fbtt-core/src/fs_list.rs`), never their absolute paths, so a child's path is built here by
 * [`childPath`] joining the name onto its parent - taking the name for a path of its own would ask
 * the server about `music space` and be told it is outside the allowed folders.
 *
 * The picked folder and the chain from the deepest root containing it stay open, so a pick is visible
 * instead of remembered somewhere off screen. Other roots and their ancestors stay closed. A child row
 * draws the folder's own name - the parent path on the end of every row would leave nothing but
 * "/var/.../media/music sp..." to read - and keeps the full path in the row's tooltip, its data attribute
 * and the request, where a root row, having no parent to borrow one from, draws its whole path. The two
 * notes the prototype draws are here too: `default` on the root named by `start`, or the first root when
 * there is no `start`, and `allowed root` on a root that is browsable but is not that one.
 *
 * @module components/FolderPicker
 */
import { useCallback, useEffect, useRef, useState } from 'react'
import type { KeyboardEvent } from 'react'
import { Folder, FolderOpen, FolderPlus } from 'lucide-react'
import { errorMessage } from '../api/client'
import type { Api } from '../api/client'
import { displaySafe } from '../format'
import { childPath, foldersTo, isInside } from '../paths'
import Banner from './Banner'
import Button from './Button'

/** The note on the row that is the server's configured download folder. */
const DEFAULT_NOTE = 'default'

/** The note on a root that is browsable but is not the default one. */
const ROOT_NOTE = 'allowed root'

/** Why the tree is not the whole filesystem, said where a person can read it. */
const HINT = 'Only the folders the server allows are listed.'

/** What an empty folder says, so a row that opens onto nothing is not read as a folder that failed. */
const EMPTY_NOTE = 'No folders inside'

/** The row indent per level: the prototype puts a nested path 20px further in than its parent. */
function indentOf(depth: number): number {
  return 12 + depth * 20
}

/** The deepest root containing `path`, so nested roots do not open their ancestors as well. */
function deepestRoot(roots: string[], path: string): string | null {
  let deepest: string | null = null
  for (const root of roots) {
    if (isInside(root, path) && (deepest === null || root.length > deepest.length)) deepest = root
  }
  return deepest
}

interface RowProps {
  client: Api
  path: string
  /** What the row draws: a child's own name, a root's whole path (`roots()` gave no parent to trim one from). */
  label: string
  depth: number
  /** The row is the server's default download folder. */
  isDefault: boolean
  /** The row is one of the roots `roots()` named. */
  isRoot: boolean
  selected: string
  open: boolean
  /** The open set, handed down so a parent's render and its child's agree on what is expanded. */
  isOpen(path: string): boolean
  /** Bumped when a folder was created, so every open folder asks `list()` again and shows it. */
  reload: number
  onPick(path: string): void
  /** Called after this row mounts, for the picker's one initial scroll. */
  onRowMount(path: string, row: HTMLButtonElement): void
}

/** One folder and, once it is open, the folders `list()` says are inside it. */
function FolderRow({
  client,
  path,
  label,
  depth,
  isDefault,
  isRoot,
  selected,
  open,
  isOpen,
  reload,
  onPick,
  onRowMount,
}: RowProps) {
  const [dirs, setDirs] = useState<string[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  const rowRef = useRef<HTMLButtonElement>(null)
  const isSelected = selected === path

  // Listed once per folder for as long as it stays open: the effect re-runs on open and on a new
  // client, never on a pick elsewhere in the tree.
  useEffect(() => {
    if (!open) return
    let cancelled = false
    let attempt = 0
    async function list(): Promise<void> {
      const current = attempt + 1
      attempt = current
      try {
        const listing = await client.list(path)
        if (cancelled || attempt !== current) return
        setDirs(listing.dirs)
        setError(null)
      } catch (cause) {
        if (cancelled || attempt !== current) return
        setError(errorMessage(cause))
      }
    }
    void list()
    return () => {
      cancelled = true
    }
  }, [client, open, path, reload])

  useEffect(() => {
    if (rowRef.current !== null) onRowMount(path, rowRef.current)
  }, [onRowMount, path])

  const note = isDefault ? DEFAULT_NOTE : isRoot ? ROOT_NOTE : null

  return (
    <li>
      <button
        ref={rowRef}
        type="button"
        data-folder={path}
        aria-pressed={isSelected}
        onClick={() => {
          onPick(path)
        }}
        style={{ paddingLeft: `${indentOf(depth)}px` }}
        className={`flex min-h-10 w-full cursor-pointer items-center gap-2.5 border-t border-ink-750 py-0 pr-3 text-left transition-colors ${
          isSelected
            ? 'bg-accent-soft text-violet-300'
            : 'bg-transparent text-body hover:bg-ink-700 hover:text-strong'
        }`}
      >
        {open ? (
          <FolderOpen className="h-3.75 w-3.75 flex-none" aria-hidden="true" />
        ) : (
          <Folder className="h-3.75 w-3.75 flex-none" aria-hidden="true" />
        )}
        <span className="min-w-0 truncate font-mono text-[12px]" title={path}>
          {displaySafe(label)}
        </span>
        {note !== null && <span className="ml-auto flex-none text-[12px] text-muted">{note}</span>}
      </button>
      {open && error !== null && (
        <div className="border-t border-ink-750 px-3 py-2">
          <Banner tone="danger">{error}</Banner>
        </div>
      )}
      {open && dirs !== null && dirs.length === 0 && (
        <p
          className="border-t border-ink-750 py-2 font-mono text-[12px] text-muted"
          style={{ paddingLeft: `${indentOf(depth + 1)}px` }}
        >
          {EMPTY_NOTE}
        </p>
      )}
      {open && dirs !== null && dirs.length > 0 && (
        <ul role="list">
          {dirs.map((name: string) => {
            // `list()` named the folder; only this join makes it a path the server recognises. The
            // row shows the name and keeps the joined path for the request, the tooltip and the key.
            const child = childPath(path, name)
            return (
              <FolderRow
                key={child}
                client={client}
                path={child}
                label={name}
                depth={depth + 1}
                isDefault={false}
                isRoot={false}
                selected={selected}
                open={isOpen(child)}
                isOpen={isOpen}
                reload={reload}
                onPick={onPick}
                onRowMount={onRowMount}
              />
            )
          })}
        </ul>
      )}
    </li>
  )
}

export interface FolderPickerProps {
  client: Api
  /** The path the dialog will send, or '' until the server has named one. */
  value: string
  /** Called once when the tree opens (with the server's default folder) and after every pick. */
  onPathChange(path: string): void
  /**
   * The folder to start in instead of the first root, when it is inside one of the roots (the Add dialog
   * starts in the default folder the settings name). Anything else starts in the first root, as before.
   * The `default` note is on the root exactly equal to this value, or on no root when none is equal.
   */
  start?: string
  /**
   * The value is the caller's own and loading must never replace it: the tree opens onto `value` and
   * `onPathChange` is called only by a pick (Settings, where a folder not under the roots stays as saved).
   */
  keep?: boolean
  /** The word over the tree. Defaults to `Save to`, the Add dialog's. */
  label?: string
}

/**
 * The roots `roots()` named, each one opening onto whatever `list()` says is inside it.
 *
 * `onPathChange` has to be stable across renders (the caller keeps it in a `useCallback`): this
 * component's roots request depends on it, and a new function identity on every render would ask the
 * server for the roots again while somebody was opening a folder.
 */
export default function FolderPicker({ client, value, onPathChange, start, keep = false, label = 'Save to' }: FolderPickerProps) {
  const [roots, setRoots] = useState<string[] | null>(null)
  const [rootsError, setRootsError] = useState<string | null>(null)
  const [openSet, setOpenSet] = useState<ReadonlySet<string>>(new Set())
  const [reload, setReload] = useState(0)
  const [naming, setNaming] = useState(false)
  const [folderName, setFolderName] = useState('')
  const [creating, setCreating] = useState(false)
  const [createError, setCreateError] = useState<string | null>(null)
  const newFolderRef = useRef<HTMLButtonElement>(null)
  // The roots are read once per client; what the tree opens onto is the value and start of that moment.
  const valueRef = useRef(value)
  const startRef = useRef(start)
  const keepRef = useRef(keep)
  const initialScrollPending = useRef(true)
  const scrollTarget = useRef<string | null>(null)

  /** Scroll the saved row only when it first appears, never after a later pick or remount. */
  const scrollRow = useCallback((path: string, row: HTMLButtonElement): void => {
    if (!initialScrollPending.current || scrollTarget.current !== path) return
    initialScrollPending.current = false
    if (typeof row.scrollIntoView === 'function') {
      row.scrollIntoView({ block: 'nearest' })
    }
  }, [])

  /** Open only the chain from the deepest root containing this folder, so a pick is visible. */
  const expand = useCallback((path: string, availableRoots: string[]): void => {
    setOpenSet((current: ReadonlySet<string>) => {
      const root = deepestRoot(availableRoots, path)
      if (root === null) return current
      const next = new Set(current)
      for (const folder of foldersTo(root, path)) next.add(folder)
      return next
    })
  }, [])

  useEffect(() => {
    initialScrollPending.current = true
    scrollTarget.current = null
    let cancelled = false
    async function load(): Promise<void> {
      try {
        const list = await client.roots()
        if (cancelled) return
        setRoots(list)
        if (keepRef.current) {
          // Nothing chosen yet: open the first root so there is something to pick, without picking it.
          const target = valueRef.current !== '' ? valueRef.current : list[0]
          scrollTarget.current = target ?? null
          if (valueRef.current !== '') expand(valueRef.current, list)
          else if (list.length > 0) expand(list[0] as string, list)
        } else if (list.length > 0) {
          // The dialog starts inside the server's default folder, not at the roof of the filesystem,
          // and it starts *inside* it: the folder is picked and opened in the same breath.
          const asked = startRef.current
          const first =
            asked !== undefined && list.some((root: string) => isInside(root, asked))
              ? asked
              : (list[0] as string)
          scrollTarget.current = first
          expand(first, list)
          onPathChange(first)
        }
      } catch (cause) {
        if (cancelled) return
        setRootsError(errorMessage(cause))
      }
    }
    void load()
    return () => {
      cancelled = true
    }
  }, [client, onPathChange, expand])

  // Nothing was named, so there is nothing to draw: the server's own reason is the whole tree, and
  // the dialog keeps its Add button shut because there is no folder to send.
  if (rootsError !== null) return <Banner tone="danger">{rootsError}</Banner>
  if (roots === null)
    return <p className="px-3 py-2 font-mono text-[12px] text-muted">Reading the folders...</p>

  const isOpen = (path: string): boolean => openSet.has(path)
  const defaultRoot = start === undefined ? roots[0] : start

  function pick(path: string): void {
    // A person's pick wins over a slow initial reveal: never scroll the list afterwards.
    initialScrollPending.current = false
    setCreateError(null)
    if (path === value) {
      // Clicking the picked folder again closes its list: the row is the only handle on it.
      setOpenSet((current: ReadonlySet<string>) => {
        const next = new Set(current)
        next.delete(path)
        return next
      })
      return
    }
    expand(path, roots ?? [])
    onPathChange(path)
  }

  /** Make the folder inside the one shown, send the name as typed (the server owns the rules), then open it. */
  async function create(): Promise<void> {
    initialScrollPending.current = false
    if (creating || folderName.trim() === '' || value === '') return
    setCreating(true)
    try {
      const made = await client.mkdir(value, folderName)
      setCreateError(null)
      closeNaming()
      setReload((count: number) => count + 1)
      expand(made, roots ?? [])
      onPathChange(made)
    } catch (cause) {
      setCreateError(errorMessage(cause))
    } finally {
      setCreating(false)
    }
  }

  /** Close the inline field and hand the focus back to `New folder`, which was unmounted while it was open. */
  function closeNaming(): void {
    setNaming(false)
    setFolderName('')
    setCreateError(null)
    setTimeout(() => {
      newFolderRef.current?.focus()
    }, 0)
  }

  function onNameKey(event: KeyboardEvent<HTMLInputElement>): void {
    // The picker sits inside the Add dialog's form: Enter creates the folder instead of adding the torrent.
    if (event.key === 'Enter') {
      event.preventDefault()
      void create()
    } else if (event.key === 'Escape') {
      // Only the field closes: preventDefault stops the dialog's own cancel, stopPropagation stops
      // the dialog shim's document listener, which does not look at defaultPrevented.
      event.preventDefault()
      event.stopPropagation()
      closeNaming()
    }
  }

  return (
    <div className="flex flex-col gap-2">
      <div className="flex items-center justify-between gap-2">
        <span className="text-[13px] text-body">{label}</span>
        {!naming && (
          <Button
            ref={newFolderRef}
            variant="secondary"
            size="sm"
            className="max-[640px]:min-h-11"
            disabled={value === ''}
            onClick={() => {
              setNaming(true)
            }}
          >
            <FolderPlus className="h-3.75 w-3.75" aria-hidden="true" />
            New folder
          </Button>
        )}
      </div>
      {naming && (
        <div className="flex flex-col gap-2 rounded-card border border-rule bg-surface p-3">
          <label htmlFor="new-folder-name" className="text-[13px] text-body">
            Folder name
          </label>
          <div className="flex flex-wrap items-center gap-2">
            <input
              id="new-folder-name"
              type="text"
              value={folderName}
              spellCheck={false}
              autoComplete="off"
              autoFocus
              onChange={(event) => {
                setFolderName(event.target.value)
              }}
              onKeyDown={onNameKey}
              className="min-h-10 min-w-0 flex-1 box-border rounded-control border border-rule bg-sunken px-3 font-mono text-[12px] text-strong outline-none transition-colors focus-visible:border-accent-light focus-visible:ring-2 focus-visible:ring-accent-soft max-[640px]:min-h-11 max-[640px]:text-base"
            />
            <Button
              className="max-[640px]:min-h-11"
              disabled={folderName.trim() === '' || creating}
              onClick={() => {
                void create()
              }}
            >
              Create
            </Button>
            <Button variant="secondary" className="max-[640px]:min-h-11" onClick={closeNaming}>
              Cancel
            </Button>
          </div>
          {createError !== null && <Banner tone="danger">{createError}</Banner>}
        </div>
      )}
      <div className="max-h-[20rem] overflow-y-auto overflow-x-hidden rounded-card border border-rule bg-sunken">
        <ul role="list">
          {roots.map((root: string) => (
            <FolderRow
              key={root}
              client={client}
              path={root}
              label={root}
              depth={0}
              isDefault={root === defaultRoot}
              isRoot
              selected={value}
              open={isOpen(root)}
              isOpen={isOpen}
              reload={reload}
              onPick={pick}
              onRowMount={scrollRow}
            />
          ))}
        </ul>
      </div>
      <span className="text-[12px] text-muted">{HINT}</span>
    </div>
  )
}
