/**
 * What the player can open, in one place.
 *
 * The rule began in the Files tab, which offers a `Play` button per row that ends in one of the
 * five video suffixes, and it is the same rule the torrent list now asks once per torrent: does
 * anything here play at all? Keeping it in two files would be two answers to one question, and a
 * torrent whose row said "playable" while every file in it said otherwise is the kind of bug that
 * looks like a stale screen. So the suffix list and the two functions live here, and both callers
 * import them.
 *
 * A BEP 47 pad file (`pad === true`) is padding, never written to disk, so it is never playable
 * whatever its path says. Paths are remote text: callers run `displaySafe` before drawing one, not
 * before testing it, because the suffix test is about the bytes the server sent.
 *
 * @module playable
 */
import type { FileInfo } from './api/client'

/** The path endings the player offers to play, matched case-insensitively. */
export const PLAYABLE_SUFFIXES = ['.mkv', '.mp4', '.m4v', '.webm', '.mov']

/** Whether a path is one the player opens, the way the Files tab offers to play it. */
export function isPlayablePath(path: string): boolean {
  const lower = path.toLowerCase()
  return PLAYABLE_SUFFIXES.some((suffix) => lower.endsWith(suffix))
}

/**
 * The files of a torrent the player can be opened on: playable path, not a pad file. File order,
 * which is the order the chooser lists them in, so the list a person reads matches the list the
 * server sent.
 */
export function playableFiles(files: FileInfo[]): FileInfo[] {
  // The answer is remote input, and a build that sends something other than a file list is no
  // reason to take the page down: anything that is not an array reads as no files, and an entry
  // that is not an object with a string path is not a file. The array itself is still walked as
  // the server sent it, so a value that throws while being read is the caller's failure to handle.
  if (!Array.isArray(files)) return []
  return files.filter((file) => {
    if (typeof file !== 'object' || file === null) return false
    if (typeof file.path !== 'string') return false
    return !file.pad && isPlayablePath(file.path)
  })
}
