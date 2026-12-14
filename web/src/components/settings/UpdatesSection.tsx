/**
 * The Updates section of Settings: the switch that decides whether this server asks GitHub once a day
 * for a newer version, the version the engine runs, and - when the last check found a newer release -
 * the notice row with its {@link DownloadLink}.
 *
 * The switch is saved at once on change - a toggle, not a form: no Save button and nothing to leave
 * unsaved. A save the server refuses puts the switch back where the server had it and shows the
 * server's own words. The answer to switching the check on does not wait for the check, so the
 * notice arrives with a later read; the switch going off forgets a known update at once, inside the
 * same save, and the notice leaves with it.
 *
 * The notice's link goes through `releaseLink`, so a server's address never reaches an `href`
 * unjudged, and the versions are the server's text drawn as text only. Inside the desktop app the
 * link opens the system browser through `ExternalLinkContext`; in a browser it is a new-tab anchor.
 *
 * A server older than the update check answers without the `updates` object: the section says so and
 * shows nothing else, the way the Advanced section says so. The section is listed on every server,
 * like its neighbours: the list in `sections.ts` names it unconditionally, and the too-old line is
 * what an older server shows in place of the form.
 *
 * @module components/settings/UpdatesSection
 */
import { useEffect, useRef, useState } from 'react'
import { ApiError, errorMessage } from '../../api/client'
import type { Api, UpdatesSettings } from '../../api/client'
import { useConnection } from '../../connection'
import Banner from '../Banner'
import DownloadLink from '../DownloadLink'
import { TOO_OLD } from './SpeedSection'

const CHECKBOX = 'h-4 w-4 accent-accent'
const ROW = 'flex items-center gap-2 text-[13px] text-body'

export default function UpdatesSection({ client: given }: { client?: Api }) {
  const connection = useConnection()
  const client = given ?? connection.api
  const [updates, setUpdates] = useState<UpdatesSettings | null>(null)
  const [tooOld, setTooOld] = useState(false)
  const [loadFailed, setLoadFailed] = useState<string | null>(null)
  const [problem, setProblem] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  // Set synchronously: a second click in the same tick must not send a second save.
  const savingRef = useRef(false)

  useEffect(() => {
    let cancelled = false
    client.settings().then(
      (all) => {
        if (cancelled) return
        // An answer without the updates object is a server without it.
        const next = all?.updates
        if (typeof next !== 'object' || next === null) setTooOld(true)
        else setUpdates(next)
      },
      (cause: unknown) => {
        if (cancelled) return
        if (cause instanceof ApiError && cause.status === 404) setTooOld(true)
        else setLoadFailed(errorMessage(cause))
      },
    )
    return () => {
      cancelled = true
    }
  }, [client])

  /** The switch: saved at once, no Save button. The optimistic value goes back when the server refuses. */
  async function toggleCheck(next: boolean): Promise<void> {
    if (updates === null || savingRef.current || next === updates.check) return
    const before = updates
    savingRef.current = true
    setBusy(true)
    setProblem(null)
    setUpdates({ ...before, check: next })
    try {
      const answer = await client.saveUpdates(next)
      // The answer is the section as the server holds it now, the switch and a known update
      // included: a save that forgot the update takes the notice with it.
      const kept = answer?.updates
      if (typeof kept === 'object' && kept !== null) setUpdates(kept)
    } catch (cause) {
      setUpdates(before)
      setProblem(errorMessage(cause))
    } finally {
      savingRef.current = false
      setBusy(false)
    }
  }

  if (tooOld) return <Banner>{TOO_OLD}</Banner>
  if (updates === null) {
    return loadFailed === null ? (
      <p className="text-[13px] text-muted">Loading...</p>
    ) : (
      <Banner tone="danger">{loadFailed}</Banner>
    )
  }

  const available = updates.available

  return (
    <div className="flex max-w-md flex-col gap-4">
      <div className="flex flex-col gap-1">
        <label className={ROW}>
          <input
            type="checkbox"
            className={CHECKBOX}
            checked={updates.check === true}
            disabled={busy}
            onChange={(event) => void toggleCheck(event.target.checked)}
          />
          Check for updates automatically
        </label>
        <p className="pl-6 text-[12px] text-muted">Asks GitHub once a day for a newer version; nothing is downloaded</p>
      </div>

      <p className="font-mono text-[13px] text-muted">Version {updates.version}</p>

      {available !== null && (
        <div className="flex flex-wrap items-center gap-2.5 rounded-card border border-rule bg-surface px-3.5 py-3">
          <span aria-hidden="true" className="h-1.5 w-1.5 flex-none rounded-full bg-error" />
          <span className="text-[13px] text-body">Version {available.version} is available.</span>
          <DownloadLink url={available.url} />
        </div>
      )}

      {problem !== null && (
        <p role="alert" className="text-[13px] text-error">
          {problem}
        </p>
      )}
    </div>
  )
}