/**
 * The Advanced section of Settings: the engine's disk cache, the check of a finished download's data
 * before it seeds, and pre-allocation of new torrents' files.
 *
 * One Save sends the whole section to `PUT /api/v1/settings/advanced`, every field named (the route
 * refuses a body that leaves one out). The cache is checked in the form first (`advanced-fields.ts`,
 * the server's own rule and words) and a refusal is shown with nothing sent. A refusal the server gives
 * (`400 invalid_setting`) is shown with the server's own words, and so is `500 advanced_not_applied`
 * (the engine did not take the values, and the server put the file back): both keep every field as
 * typed, still unsaved.
 *
 * The player the terminal client starts is that machine's own setting and is not here: a web page can
 * never set a program for a server to run.
 *
 * A server older than the advanced settings answers `404`, or answers the settings without the
 * `advanced` object: the section then says so and nothing else is shown, with nothing left unsaved.
 *
 * @module components/settings/AdvancedSection
 */
import { useEffect, useRef, useState } from 'react'
import { ApiError, errorMessage } from '../../api/client'
import type { AdvancedSettings, Api } from '../../api/client'
import { useConnection } from '../../connection'
import { displaySafe } from '../../format'
import Banner from '../Banner'
import Button from '../Button'
import TextField from '../TextField'
import { TOO_OLD } from './SpeedSection'
import { BAD_CACHE, parseCacheSize } from './advanced-fields'
import { useSectionDirty } from './useSectionDirty'

const CHECKBOX = 'h-4 w-4 accent-accent'
const ROW = 'flex items-center gap-2 text-[13px] text-body'

interface Values {
  cache: string
  recheck: boolean
  preallocate: boolean
}

function fromSettings(advanced: AdvancedSettings): Values {
  return {
    cache: String(advanced.cache_size_mib),
    recheck: advanced.recheck_on_completion,
    preallocate: advanced.preallocate,
  }
}

export default function AdvancedSection({ client: given }: { client?: Api }) {
  const connection = useConnection()
  const client = given ?? connection.api
  const [values, setValues] = useState<Values | null>(null)
  // The values as the server last held them: what "unsaved" is measured against.
  const [base, setBase] = useState<Values | null>(null)
  const [tooOld, setTooOld] = useState(false)
  const [loadFailed, setLoadFailed] = useState<string | null>(null)
  const [problem, setProblem] = useState<string | null>(null)
  const [saved, setSaved] = useState(false)
  const [busy, setBusy] = useState(false)
  // Set synchronously: a second Enter or click in the same tick must not send a second save.
  const savingRef = useRef(false)
  // Bumped by every edit and every save: an answer to a save with an edit typed after it does not replace
  // what was typed.
  const generation = useRef(0)

  function show(next: AdvancedSettings): void {
    setValues(fromSettings(next))
    setBase(fromSettings(next))
  }

  useEffect(() => {
    let cancelled = false
    client.settings().then(
      (all) => {
        if (cancelled) return
        // An answer without the advanced object is a server without it.
        if (typeof all?.advanced !== 'object' || all.advanced === null) setTooOld(true)
        else show(all.advanced)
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

  const dirty =
    !tooOld &&
    values !== null &&
    base !== null &&
    (values.cache !== base.cache || values.recheck !== base.recheck || values.preallocate !== base.preallocate)

  async function save(): Promise<boolean> {
    if (values === null || savingRef.current) return false
    setSaved(false)
    const cache = parseCacheSize(values.cache)
    if (!cache.ok) {
      setProblem(BAD_CACHE)
      return false
    }
    setProblem(null)
    savingRef.current = true
    setBusy(true)
    generation.current += 1
    const mine = generation.current
    try {
      const answer = await client.saveAdvanced({
        cache_size_mib: cache.value,
        recheck_on_completion: values.recheck,
        preallocate: values.preallocate,
      })
      // A server that answers with the section refilled is the one that kept it. Edited since the save
      // went out: the answer is what is saved now, and the form keeps what was typed, still unsaved.
      if (typeof answer?.advanced === 'object' && answer.advanced !== null) {
        if (generation.current === mine) show(answer.advanced)
        else setBase(fromSettings(answer.advanced))
      }
      // `Saved.` speaks for the form only when the form is what was saved.
      if (generation.current === mine) setSaved(true)
      return true
    } catch (cause) {
      if (cause instanceof ApiError && cause.status === 404) {
        setTooOld(true)
        return false
      }
      // The server's own words, `advanced_not_applied` included; every field stays as typed.
      setProblem(errorMessage(cause))
      return false
    } finally {
      savingRef.current = false
      setBusy(false)
    }
  }

  useSectionDirty(dirty, save)

  if (tooOld) return <Banner>{TOO_OLD}</Banner>
  if (values === null) {
    return loadFailed === null ? (
      <p className="text-[13px] text-muted">Loading...</p>
    ) : (
      <Banner tone="danger">{loadFailed}</Banner>
    )
  }

  function change(next: Partial<Values>): void {
    generation.current += 1
    setValues({ ...values!, ...next })
    setSaved(false)
  }

  return (
    <form
      className="flex max-w-md flex-col gap-3"
      onSubmit={(event) => {
        event.preventDefault()
        void save()
      }}
    >
      <TextField
        label="Disk cache MiB"
        inputMode="numeric"
        className="font-mono"
        value={values.cache}
        onChange={(event) => change({ cache: event.target.value })}
      />
      <label className={ROW}>
        <input
          type="checkbox"
          className={CHECKBOX}
          checked={values.recheck}
          onChange={(event) => change({ recheck: event.target.checked })}
        />
        Check files again when a download completes
      </label>
      <label className={ROW}>
        <input
          type="checkbox"
          className={CHECKBOX}
          checked={values.preallocate}
          onChange={(event) => change({ preallocate: event.target.checked })}
        />
        Reserve disk space for new torrents
      </label>
      {problem !== null && (
        <p role="alert" className="text-[13px] text-error">
          {displaySafe(problem)}
        </p>
      )}
      {saved && <p className="text-[13px] text-muted">Saved.</p>}
      <div>
        <Button type="submit" disabled={busy}>
          Save
        </Button>
      </div>
    </form>
  )
}
