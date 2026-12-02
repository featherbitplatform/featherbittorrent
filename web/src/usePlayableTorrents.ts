/**
 * Which torrents on the list hold something the player can open.
 *
 * The list the server answers carries no file names, so a torrent's Play button has to be decided
 * from its file list, and a file list is one request per torrent. This hook is that work, kept
 * small on purpose: it asks each torrent once, remembers one boolean per torrent, and hands the
 * screen a set of ids. The file lists themselves are never kept - the button only needs to know
 * whether there is a video in there, and the moment it is pressed `PlayTorrent` reads the list
 * again for the numbers that are true then.
 *
 * Four rules keep the asking honest:
 *
 * - A torrent is asked only once it has its metadata. Before that the server has no file list to
 *   answer with, and a refusal would look exactly like a torrent with nothing to play. The file
 *   list of a torrent does not change after its metadata arrives, which is why one answer is all
 *   it ever needs.
 * - At most two requests are in flight, in the order the rows are listed. A person with two
 *   hundred torrents should not open two hundred requests on the first second of the page.
 * - Nothing is asked while the screen is not shown. The screen passes `!hidden`, the same flag
 *   that tells its live loop the page is not being looked at; the answers it already has stay.
 * - A failure is not an answer. It is retried, but not before thirty seconds have passed, and it
 *   is silent: the only trace of it is that the torrent has no Play button yet. A torrent that
 *   leaves the list is forgotten entirely, so the memory is bounded by the list rather than by
 *   everything the page has ever seen.
 *
 * The returned set is rebuilt only when its contents change: the table receives it as a prop and
 * re-renders with the rows every second, and a set that was a new object every second would redraw
 * every row for nothing.
 *
 * @module usePlayableTorrents
 */
import { useEffect, useMemo, useRef, useState } from 'react'
import type { Api } from './api/client'
import type { TorrentRow } from './live'
import { playableFiles } from './playable'

/** How many `client.files` calls may be on the wire at once. */
const IN_FLIGHT_LIMIT = 2
/** How long a torrent whose file list was refused waits before it is asked again. */
const RETRY_AFTER_MS = 30_000

/**
 * The ids, among `rows`, of torrents known to hold at least one playable file.
 *
 * @param client The page's client; only `files` is ever called.
 * @param rows The rows the screen is showing, in server order.
 * @param active Whether the screen is shown at all (the screen's `!hidden`). Nothing is asked
 *   while it is false.
 */
export function usePlayableTorrents(
  client: Api,
  rows: TorrentRow[],
  active: boolean,
): ReadonlySet<string> {
  // One boolean per torrent id, and nothing else: the answer is all the button needs.
  const [answers, setAnswers] = useState<Record<string, boolean>>({})
  // The ids whose file list is on the wire right now.
  const inFlight = useRef<Set<string>>(new Set())
  // When each id's last request failed, so a retry can be spaced. A ref, because it is the loop's
  // bookkeeping rather than something the screen draws.
  const failedAt = useRef<Map<string, number>>(new Map())
  // The ids in the last render's rows, for a request that lands after its torrent left.
  const present = useRef<Set<string>>(new Set())
  // Whether this hook is still mounted: a request that lands after unmount must not touch state.
  const mounted = useRef(true)
  // The one pending retry, so the timer does not outlive the hook.
  const retryTimer = useRef<ReturnType<typeof setTimeout> | null>(null)

  useEffect(() => {
    mounted.current = true
    return () => {
      mounted.current = false
      if (retryTimer.current !== null) clearTimeout(retryTimer.current)
      retryTimer.current = null
    }
  }, [])

  // The ids on the list right now, and the bookkeeping that is about them alone: a torrent that
  // left has no request worth counting and no failure worth spacing any more.
  const presentIds = useMemo(() => new Set(rows.map((row) => row.id)), [rows])
  useEffect(() => {
    present.current = presentIds
    for (const id of [...inFlight.current]) if (!presentIds.has(id)) inFlight.current.delete(id)
    for (const id of [...failedAt.current.keys()]) {
      if (!presentIds.has(id)) failedAt.current.delete(id)
    }
  }, [presentIds])

  // Forget the answers of torrents that are no longer in the list. Dropping them during render is
  // React's own pattern for state derived from props (the one `Files.tsx` uses for a priority
  // choice that a new file list made stale): what is remembered is exactly the torrents on the
  // list, so the memory is bounded by it, and a torrent that comes back is one nobody has asked
  // about yet.
  const gone = Object.keys(answers).filter((id) => !presentIds.has(id))
  if (gone.length > 0) {
    const next = { ...answers }
    for (const id of gone) delete next[id]
    setAnswers(next)
  }

  useEffect(() => {
    if (!active) return
    const now = Date.now()

    /**
     * Arm the one retry timer for the earliest failure that is not due yet. A new answers object
     * is the reason to look again; its contents do not change, so the returned set keeps its
     * identity and no row is redrawn for a retry.
     */
    function scheduleRetry(): void {
      if (retryTimer.current !== null) clearTimeout(retryTimer.current)
      retryTimer.current = null
      let earliest = Number.POSITIVE_INFINITY
      for (const at of failedAt.current.values()) {
        earliest = Math.min(earliest, at + RETRY_AFTER_MS)
      }
      if (!Number.isFinite(earliest)) return
      retryTimer.current = setTimeout(
        () => {
          retryTimer.current = null
          if (!mounted.current) return
          setAnswers((current) => ({ ...current }))
        },
        Math.max(0, earliest - Date.now()),
      )
    }

    function settle(id: string, playable: boolean): void {
      inFlight.current.delete(id)
      // A torrent that left while its request was out is not remembered: it is a stranger again.
      if (!mounted.current || !present.current.has(id)) return
      failedAt.current.delete(id)
      setAnswers((current) => (current[id] === playable ? current : { ...current, [id]: playable }))
    }

    function fail(id: string): void {
      inFlight.current.delete(id)
      if (!mounted.current) return
      // Not an answer, so nothing is stored: the torrent simply has no button yet. The time is
      // kept so the next attempt is at least thirty seconds away.
      failedAt.current.set(id, Date.now())
    }

    let slots = IN_FLIGHT_LIMIT - inFlight.current.size
    for (const row of rows) {
      if (slots <= 0) break
      if (!row.has_metadata) continue
      if (answers[row.id] !== undefined) continue
      if (inFlight.current.has(row.id)) continue
      const failed = failedAt.current.get(row.id)
      if (failed !== undefined && now - failed < RETRY_AFTER_MS) continue

      slots -= 1
      inFlight.current.add(row.id)
      // The attempt is the answer to the failure: if this one fails too, `fail` records it again.
      failedAt.current.delete(row.id)
      void client.files(row.id).then(
        (files) => {
          settle(row.id, playableFiles(files).length > 0)
        },
        () => {
          fail(row.id)
        },
      )
    }
    // Any failure that is still inside its pause keeps its retry armed, even if nothing else in
    // this pass changed.
    scheduleRetry()
  }, [client, rows, active, answers])

  // The key is the contents, so the set below is a new object only when what it holds changed.
  const key = useMemo(
    () =>
      Object.keys(answers)
        .filter((id) => answers[id])
        .sort()
        .join('\u0000'),
    [answers],
  )
  return useMemo(() => new Set(key === '' ? [] : key.split('\u0000')), [key])
}
