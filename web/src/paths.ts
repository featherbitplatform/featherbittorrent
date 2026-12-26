/**
 * The one place a folder *name* becomes a *path*.
 *
 * `GET /api/v1/fs/list` answers the bare names of the folders inside a path
 * (`crates/fbtt-core/src/fs_list.rs`), never their absolute paths, and `GET /api/v1/fs/roots` names
 * roots but nothing below them - so the only way the picker can reach a child folder is by joining
 * the name onto the parent's own path. Getting that join wrong is not a display bug: asking the
 * server about `music space` instead of `/downloads/music space` is refused as
 * `path_not_allowed`, exactly like a path somebody typed by hand.
 *
 * @module paths
 */

/** The separator used by `childPath` for this spelling of a path. */
function pathSeparator(path: string): string {
  return path.includes('\\') && !path.includes('/') ? '\\' : '/'
}

/**
 * The absolute path of a folder `list()` only named, given the path of its parent.
 *
 * The separator is the one the parent already uses: `\` for a path written the way a Windows server
 * writes them, `/` for every other parent, and a parent that already ends in its own separator
 * (`/`, `C:\`) is not doubled.
 */
export function childPath(parent: string, name: string): string {
  const separator = pathSeparator(parent)
  return parent.endsWith(separator) ? parent + name : parent + separator + name
}

/**
 * The part of `path` below `root`, including its leading separator, or null when `path` is outside it.
 * Trailing separators on a root do not change the answer, and a separator is required at the boundary so
 * `/srv/downloads-wide` is not below `/srv/downloads`.
 */
function relativeTo(root: string, path: string): string | null {
  if (root === '') return null
  const base = root.replace(/[\\/]+$/, '')
  if (path === root || path === base) return ''
  if (!path.startsWith(base)) return null
  const rest = path.slice(base.length)
  if (rest === '') return ''
  return rest.startsWith(pathSeparator(root)) ? rest : null
}

/** Whether `path` is `root` itself or a folder below it, for POSIX and Windows spellings alike. */
export function isInside(root: string, path: string): boolean {
  return relativeTo(root, path) !== null
}

/** The folders from `root` down to `path`, both included, built with {@link childPath}. */
export function foldersTo(root: string, path: string): string[] {
  const relative = relativeTo(root, path)
  if (relative === null) return []
  const folders = [root]
  const names = relative.split(pathSeparator(root)).filter(Boolean)
  for (const name of names) {
    const parent = folders[folders.length - 1]
    if (parent !== undefined) folders.push(childPath(parent, name))
  }
  return folders
}
