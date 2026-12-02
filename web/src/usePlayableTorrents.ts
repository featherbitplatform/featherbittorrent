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
 * Five rules keep the asking honest:
 *
 * - A torrent is asked only once it has its metadata. Before that the server has no file list to
 *   answer with, and a refusal would look exactly like a torrent with nothing to play. The file
 *   list of a torrent does not change after its metadata arrives, which is why one answer is all
 *   it ever needs.
 * - At most two requests are in flight, in the order the rows are listed. A person with two
 *   hundred torrents should not open two hundred requests on the first second of the page. A slot
 *   belongs to a request, not to a row: it is released when that request settles or fails, never
 *   because its torrent left the list, so a request still on the wire cannot have its slot handed
 *   to another torrent and leave three or four of them in flight at once.
 * - Nothing is asked while the screen is not shown. The screen passes `!hidden`, the same flag
 *   that tells its live loop the page is not being looked at; the answers it already has stay.
 * - A failure is not an answer. It is retried, but not before thirty seconds have passed, and it
 *   is silent: the only trace of it is that the torrent has no Play button yet. The retry timer is
 *   armed only for a failure that is still in its pause; a failure that is already due waits for
 *   the next request to settle or fail rather than spinning a zero-delay timer, which would
 *   re-render the whole screen on every tick.
 * - A request is identified by a token. A late answer or failure from a request that a torrent
 *   coming back has already replaced changes nothing, so a failure can never be recorded for a
 *   torrent that has an answer, and no entry outlives the question it belongs to. A torrent that
 *   leaves the list is forgotten entirely, so the memory is bounded by the list rather than by
 *   everything the page has ever seen.
 *
 * The returned set is rebuilt only when its contents change: the table receives it as a prop and
 * re-renders with the rows every second, and a set that was a new object every second would redraw
 * every row for nothing.
 *
 * @module usePlayableTorrents
 */
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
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
  // Bumped whenever a request settles or fails, including one whose answer is ignored. It is the
  // effect's reason to run again: a freed slot must be refilled and a newly recorded failure must
  // arm its retry without waiting for the screen's next second.
  const [pass, setPass] = useState(0)
  const bump = useCallback((): void => {
    setPass((n) => n + 1)
  }, [])
  // Every request on the wire, token -> the torrent it asked about. The map is the slots: one
  // entry is one request, and it leaves only when that request settles or fails.
  const inFlight = useRef<Map<number, string>>(new Map())
  // The newest request for each present torrent id. A torrent that left and came back has no entry
  // here (the prune effect removes it), so it is a question to ask again; an answer or failure
  // from the older request is about a question that was superseded.
  const latest = useRef<Map<string, number>>(new Map())
  // The token the next request gets. One number per request, never reused.
  const nextToken = useRef(0)
  // When each id's last request failed, so a retry can be spaced. A ref, because it is the loop's
  // bookkeeping rather than something the screen draws.
  const failedAt = useRef<Map<string, number>>(new Map())
  // The ids in the last render's rows, for a request that lands after its torrent left.
  const present = useRef<Set<string>>(new Set())
  // The answers as of the last render, for a failure that lands after the effect that started it
  // has run again with a newer `answers`.
  const answersRef = useRef<Record<string, boolean>>(answers)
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

  useEffect(() => {
    answersRef.current = answers
  }, [answers])

  // The ids on the list right now, and the bookkeeping that is about them alone: a torrent that
  // left has no failure worth spacing and no current request any more. Its request, if it is still
  // on the wire, keeps its slot until it answers, so it is never counted twice.
  const presentIds = useMemo(() => new Set(rows.map((row) => row.id)), [rows])
  useEffect(() => {
    present.current = presentIds
    for (const id of [...failedAt.current.keys()]) {
      if (!presentIds.has(id)) failedAt.current.delete(id)
    }
    for (const id of [...latest.current.keys()]) {
      if (!presentIds.has(id)) latest.current.delete(id)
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
     * Arm the one retry timer for the earliest failure that is not due yet. A failure that is
     * already due is not a reason to set a zero-delay timer: the loop below asks it in this pass
     * when a slot is free, and when one is not, the next settle or fail runs this effect again. A
     * timer per due failure would re-render the screen on every tick for as long as the slots stay
     * busy.
     */
    function scheduleRetry(): void {
      if (retryTimer.current !== null) clearTimeout(retryTimer.current)
      retryTimer.current = null
      let earliest = Number.POSITIVE_INFINITY
      for (const at of failedAt.current.values()) {
        const due = at + RETRY_AFTER_MS
        if (due > now) earliest = Math.min(earliest, due)
      }
      if (!Number.isFinite(earliest)) return
      retryTimer.current = setTimeout(
        () => {
          retryTimer.current = null
          if (!mounted.current) return
          bump()
        },
        earliest - Date.now(),
      )
    }

    function settle(token: number, playable: boolean): void {
      const id = inFlight.current.get(token)
      inFlight.current.delete(token)
      if (!mounted.current || id === undefined) return
      // A request a returning torrent has already replaced is not the answer to anything on the
      // list now: free its slot, but record nothing.
      const superseded = latest.current.get(id) !== token
      if (!superseded) latest.current.delete(id)
      if (!superseded && present.current.has(id)) {
        failedAt.current.delete(id)
        setAnswers((current) =>
          current[id] === playable ? current : { ...current, [id]: playable },
        )
      }
      bump()
    }

    function fail(token: number): void {
      const id = inFlight.current.get(token)
      inFlight.current.delete(token)
      if (!mounted.current || id === undefined) return
      const superseded = latest.current.get(id) !== token
      if (!superseded) latest.current.delete(id)
      // Not an answer, so nothing is stored: the torrent simply has no button yet. The time is
      // kept so the next attempt is at least thirty seconds away. A failure from a superseded
      // request, or for a torrent that already has an answer, is not recorded at all: no entry
      // that nothing can clear, and no retry for a question already answered.
      if (!superseded && present.current.has(id) && answersRef.current[id] === undefined) {
        failedAt.current.set(id, Date.now())
      }
      bump()
    }

    let slots = IN_FLIGHT_LIMIT - inFlight.current.size
    for (const row of rows) {
      if (slots <= 0) break
      if (!row.has_metadata) continue
      if (answers[row.id] !== undefined) continue
      // A request for this present torrent is still out: it is the question being asked.
      if (latest.current.has(row.id)) continue
      const failed = failedAt.current.get(row.id)
      if (failed !== undefined && now - failed < RETRY_AFTER_MS) continue

      slots -= 1
      const token = nextToken.current
      nextToken.current += 1
      inFlight.current.set(token, row.id)
      latest.current.set(row.id, token)
      // The attempt is the answer to the failure: if this one fails too, `fail` records it again.
      failedAt.current.delete(row.id)
      // Reading the answer is part of the request: a value the server should not have sent, one
      // that throws while it is read, fails the request like a refusal does. A throw left inside
      // the success handler would neither settle nor fail, and the slot would be held for the
      // page's life.
      void client
        .files(row.id)
        .then((files) => playableFiles(files).length > 0)
        .then(
          (ok) => {
            settle(token, ok)
          },
          () => {
            fail(token)
          },
        )
    }
    // Any failure that is still inside its pause keeps its retry armed, even if nothing else in
    // this pass changed.
    scheduleRetry()
  }, [client, rows, active, answers, pass, bump])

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
