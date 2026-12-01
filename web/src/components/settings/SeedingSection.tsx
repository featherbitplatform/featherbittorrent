/**
 * The Seeding section of Settings: the two limits (the share ratio and the seeding time) and the
 * action taken when a limit is reached.
 *
 * One Save sends the whole section to `PUT /api/v1/settings/seeding`. An empty field is no limit:
 * it goes out as `null`, and a field that is not a plain number is refused in the form with its own
 * line and nothing sent. A refusal the server gives is shown under the form with the server's own
 * words and every field stays as typed. A save's answer replaces the form only when nothing was typed
 * while it was out; otherwise it becomes what "unsaved" is measured against and the typed values stay,
 * still unsaved, with no `Saved.` over them.
 *
 * A server older than the seeding setting answers `404` to `GET /api/v1/settings`, or answers without
 * the `seeding` object: the section then says so and nothing else is shown.
 *
 * @module components/settings/SeedingSection
 */
import { useEffect, useRef, useState } from 'react'
import { ApiError, errorMessage } from '../../api/client'
import type { Api, SeedAction, SeedingSettings } from '../../api/client'
import { useConnection } from '../../connection'
import { displaySafe } from '../../format'
import Banner from '../Banner'
import Button from '../Button'
import TextField from '../TextField'
import { TOO_OLD } from './SpeedSection'
import { useSectionDirty } from './useSectionDirty'
import { parseMinutes, parseRatio, ratioText } from './seeding-fields'

const HELP = 'Limits apply to queued torrents, not to ones you started by force.'
const RATIO_REFUSAL = 'The ratio must be a number from 0 to 9999.'
const MINUTES_REFUSAL = 'The seeding time must be from 1 to 525600 minutes.'

const FIELD =
  'box-border min-h-10 rounded-control border border-rule bg-sunken px-3 text-strong outline-none focus-visible:border-accent-light focus-visible:ring-2 focus-visible:ring-accent-soft'

interface Values {
  ratio: string
  minutes: string
  action: SeedAction
}

/** The action as the form holds it, whatever the server sent: an unknown value reads as `pause`. */
function actionOf(value: string): SeedAction {
  return value === 'remove' ? 'remove' : 'pause'
}

function fromSettings(seeding: SeedingSettings): Values {
  return {
    ratio: seeding.ratio === null ? '' : ratioText(seeding.ratio),
    minutes: seeding.minutes === null ? '' : String(seeding.minutes),
    action: actionOf(seeding.action),
  }
}

export default function SeedingSection({ client: given }: { client?: Api }) {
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
  // Bumped by every edit: an answer to a save with an edit typed after it does not replace what was typed.
  const edits = useRef(0)

  function show(next: SeedingSettings): void {
    setValues(fromSettings(next))
    setBase(fromSettings(next))
  }

  useEffect(() => {
    let cancelled = false
    client.settings().then(
      (all) => {
        if (cancelled) return
        // An answer without the seeding object is a server without it.
        if (typeof all?.seeding !== 'object' || all.seeding === null) setTooOld(true)
        else show(all.seeding)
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
    (values.ratio !== base.ratio || values.minutes !== base.minutes || values.action !== base.action)

  async function save(): Promise<boolean> {
    if (values === null || savingRef.current) return false
    setSaved(false)
    const ratio = parseRatio(values.ratio)
    if (!ratio.ok) {
      setProblem(RATIO_REFUSAL)
      return false
    }
    const minutes = parseMinutes(values.minutes)
    if (!minutes.ok) {
      setProblem(MINUTES_REFUSAL)
      return false
    }
    setProblem(null)
    savingRef.current = true
    setBusy(true)
    const typed = edits.current
    try {
      const answer = await client.saveSeeding({
        ratio: ratio.value,
        minutes: minutes.value,
        action: values.action,
      })
      // A server that answers with the section refilled is the one that kept it. Edited since the save
      // went out: the answer is what is saved now, and the form keeps what was typed, still unsaved.
      const untouched = edits.current === typed
      if (typeof answer?.seeding === 'object' && answer.seeding !== null) {
        if (untouched) show(answer.seeding)
        else setBase(fromSettings(answer.seeding))
      }
      if (untouched) setSaved(true)
      return true
    } catch (cause) {
      if (cause instanceof ApiError && cause.status === 404) {
        setTooOld(true)
        return false
      }
      // The server's own words; every field stays as typed.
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
    edits.current += 1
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
        label="Stop seeding at ratio"
        inputMode="decimal"
        className="font-mono"
        value={values.ratio}
        onChange={(event) => change({ ratio: event.target.value })}
      />
      <TextField
        label="Stop seeding after minutes"
        inputMode="numeric"
        className="font-mono"
        value={values.minutes}
        onChange={(event) => change({ minutes: event.target.value })}
      />
      <div className="flex flex-col gap-1.5">
        <label htmlFor="seeding-action" className="text-[13px] text-body">
          When a limit is reached
        </label>
        <select
          id="seeding-action"
          value={values.action}
          onChange={(event) => change({ action: event.target.value as SeedAction })}
          className={`${FIELD} cursor-pointer`}
        >
          <option value="pause">Pause the torrent</option>
          <option value="remove">Remove the torrent, keep its files</option>
        </select>
      </div>
      <p className="text-[12px] text-muted">{HELP}</p>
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
