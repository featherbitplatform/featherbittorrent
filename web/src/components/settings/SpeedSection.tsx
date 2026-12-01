/**
 * The Speed section of Settings: the two rate limits and, under a `Queue` sub-heading, the three
 * counts of active torrents, and under an `Alternative limits` sub-heading the alternative pair,
 * and a `Schedule` block with the switch's window (`Switch on a schedule`, `From` and `To`, and
 * the days the window applies on).
 *
 * The numbers and their words are the terminal's settings screen's: KiB/s for the rates, `0` or
 * nothing meaning unlimited. One Save sends what changed: the normal half to
 * `PUT /api/v1/settings/speed` and the alternative half to `PUT /api/v1/settings/alt-speed`, speed
 * first when both changed. A value that is not a plain non-negative whole number is refused in the
 * form with nothing sent, so half-typed text never quietly becomes unlimited. So is a schedule time
 * that is not `HH:MM` from 00:00 to 23:59, and a schedule with no day, in the core's own words.
 *
 * A save's answer replaces the form only when nothing was typed while it was out; otherwise it becomes
 * what "unsaved" is measured against and the typed values stay, still unsaved, with no `Saved.` over them.
 *
 * A server older than the settings routes answers `404` to `GET /api/v1/settings`. The section then
 * says so and keeps working through the engine routes as it always did: the rates come from the
 * session row (bytes per second) and the queue is read and written back as a whole object, so the
 * fields this page never shows (slow-torrent rules, grace, interval) are not reset.
 *
 * @module components/settings/SpeedSection
 */
import { useEffect, useRef, useState } from 'react'
import { ApiError, errorMessage } from '../../api/client'
import type { Api, AltSpeedSettings, SpeedSettings } from '../../api/client'
import { useConnection } from '../../connection'
import Banner from '../Banner'
import Button from '../Button'
import TextField from '../TextField'
import { useSectionDirty } from './useSectionDirty'

/** The line shown when the server has no settings routes. */
export const TOO_OLD = 'This server is too old to change its settings here. Update it to change them.'

type Queue = Awaited<ReturnType<Api['queueSettings']>>

const RATES = [
  { key: 'down', label: 'Download limit KiB/s' },
  { key: 'up', label: 'Upload limit KiB/s' },
] as const
const COUNTS = [
  { key: 'downloads', label: 'Active downloads' },
  { key: 'seeds', label: 'Active seeds' },
  { key: 'total', label: 'Active total' },
] as const

const ALT_RATES = [
  { key: 'altDownload', label: 'Alternative download limit KiB/s' },
  { key: 'altUpload', label: 'Alternative upload limit KiB/s' },
] as const

/** The days the schedule's window applies on, in the order the checkboxes and the wire name them. */
const DAYS = ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'] as const
const DAY_LABELS: Record<(typeof DAYS)[number], string> = {
  mon: 'Mon',
  tue: 'Tue',
  wed: 'Wed',
  thu: 'Thu',
  fri: 'Fri',
  sat: 'Sat',
  sun: 'Sun',
}

type Key = (typeof RATES)[number]['key'] | (typeof COUNTS)[number]['key']
type AltKey = (typeof ALT_RATES)[number]['key']
type ScheduleKey = 'from' | 'to'

/** The core's refusals of a schedule (`SettingsProblem::message`), word for word. */
const BAD_CLOCK_TIME = 'Write the time as HH:MM, from 00:00 to 23:59.'
const NO_DAYS = 'Choose at least one day.'
const CLOCK_TIME = /^([01]\d|2[0-3]):[0-5]\d$/
type Values = Record<Key, string>

/** The alternative half of the form: the two rates and the schedule's window, as the form holds them. */
interface AltValues {
  download: string
  upload: string
  enabled: boolean
  from: string
  to: string
  days: string[]
}

/** What an old server's engine routes held when the form was filled, for sending untouched rates back exactly. */
interface Legacy {
  queue: Queue
  down: number
  up: number
}

/** KiB/s for display, rounded up so a limit that is not zero never reads as 0 (which means unlimited). */
const kib = (bytes: number): string => String(Math.ceil(bytes / 1024))

/** Nothing typed is 0 (unlimited); otherwise digits only, and a safe integer so no precision is lost on the wire. */
function parse(text: string): number | null {
  const trimmed = text.trim()
  if (trimmed === '') return 0
  if (!/^\d+$/.test(trimmed)) return null
  const value = Number(trimmed)
  return Number.isSafeInteger(value) ? value : null
}

const text = (n: number | null): string => String(n ?? 0)
const orNull = (n: number): number | null => (n === 0 ? null : n)

function fromSettings(speed: SpeedSettings): Values {
  return {
    down: text(speed.download_kib),
    up: text(speed.upload_kib),
    downloads: text(speed.active_downloads),
    seeds: text(speed.active_seeds),
    total: text(speed.active_total),
  }
}

const same = (a: Values, b: Values): boolean =>
  a.down === b.down && a.up === b.up && a.downloads === b.downloads && a.seeds === b.seeds && a.total === b.total

/** The alternative half as the form holds it, in the order the days arrive on the wire. */
function fromAlt(alt: AltSpeedSettings): AltValues {
  const days = new Set(alt.schedule.days)
  return {
    download: text(alt.download_kib),
    upload: text(alt.upload_kib),
    enabled: alt.schedule.enabled,
    from: alt.schedule.from,
    to: alt.schedule.to,
    days: DAYS.filter((day) => days.has(day)),
  }
}

const sameAlt = (a: AltValues, b: AltValues): boolean =>
  a.download === b.download &&
  a.upload === b.upload &&
  a.enabled === b.enabled &&
  a.from === b.from &&
  a.to === b.to &&
  a.days.length === b.days.length &&
  a.days.every((day, index) => day === b.days[index])

export default function SpeedSection({ client: given }: { client?: Api }) {
  const connection = useConnection()
  const client = given ?? connection.api
  const [values, setValues] = useState<Values | null>(null)
  // The values as the server last held them: what "unsaved" is measured against.
  const [base, setBase] = useState<Values | null>(null)
  // The alternative half as the server last held it, or null on a server that has no
  // `alt_speed` at all (the alternative blocks are then not shown).
  const [alt, setAlt] = useState<AltValues | null>(null)
  const [altBase, setAltBase] = useState<AltValues | null>(null)
  // The switch, as the server last said it. The form does not show it: the header's toggle owns it.
  // A save of the rates carries it and the server keeps whatever the file has, so a stale copy is never written.
  const [altActive, setAltActive] = useState(false)
  const [legacy, setLegacy] = useState<Legacy | null>(null)
  const [problem, setProblem] = useState<{ key: Key | AltKey | ScheduleKey | null; text: string } | null>(null)
  const [loadFailed, setLoadFailed] = useState<string | null>(null)
  const [saved, setSaved] = useState(false)
  const [busy, setBusy] = useState(false)
  // Set synchronously: a second Enter or click in the same tick must not send a second save.
  const savingRef = useRef(false)
  // Bumped by every edit: an answer to a save with an edit typed after it does not replace what was typed.
  const edits = useRef(0)

  useEffect(() => {
    let cancelled = false
    function show(v: Values): void {
      setValues(v)
      setBase(v)
    }
    client.settings().then(
      (all) => {
        if (cancelled) return
        // An answer without the speed object is not a settings answer at all.
        if (typeof all?.speed !== 'object' || all.speed === null) setLoadFailed('The server sent no speed settings.')
        else {
          show(fromSettings(all.speed))
          // An answer without the alternative pair is a server without it: the blocks are
          // not shown and saving Speed still works.
          if (typeof all?.alt_speed === 'object' && all.alt_speed !== null) {
            setAlt(fromAlt(all.alt_speed))
            setAltBase(fromAlt(all.alt_speed))
            setAltActive(all.alt_speed.active)
          }
        }
      },
      (cause: unknown) => {
        if (cancelled) return
        if (!(cause instanceof ApiError) || cause.status !== 404) {
          setLoadFailed(errorMessage(cause))
          return
        }
        // An older server: the engine routes, as before.
        Promise.all([client.session(), client.queueSettings()]).then(
          ([session, queue]) => {
            if (cancelled) return
            setLegacy({ queue, down: session.download_limit, up: session.upload_limit })
            show({
              down: kib(session.download_limit),
              up: kib(session.upload_limit),
              downloads: text(queue.active_downloads ?? null),
              seeds: text(queue.active_seeds ?? null),
              total: text(queue.active_limit ?? null),
            })
          },
          (inner: unknown) => {
            if (!cancelled) setLoadFailed(errorMessage(inner))
          },
        )
      },
    )
    return () => {
      cancelled = true
    }
  }, [client])

  const normalChanged = values !== null && base !== null && !same(values, base)
  const altChanged = alt !== null && altBase !== null && !sameAlt(alt, altBase)
  const dirty = normalChanged || altChanged

  /** Send what changed. True when the server kept it; false (with the reason shown) when it did not. */
  async function save(): Promise<boolean> {
    if (values === null || base === null || savingRef.current) return false
    setSaved(false)
    const parsed = {} as Record<Key, number>
    for (const { key, label } of [...RATES, ...COUNTS]) {
      const value = parse(values[key])
      if (value === null) {
        setProblem({ key, text: `${label}: enter a whole number, 0 or nothing for unlimited.` })
        return false
      }
      parsed[key] = value
    }
    const parsedAlt = {} as Record<AltKey, number>
    if (alt !== null) {
      for (const { key, label } of ALT_RATES) {
        const value = parse(alt[key === 'altDownload' ? 'download' : 'upload'])
        if (value === null) {
          setProblem({ key, text: `${label}: enter a whole number, 0 or nothing for unlimited.` })
          return false
        }
        parsedAlt[key] = value
      }
      // The schedule is checked only when it is about to be sent: a file may hold one with no days, and that
      // must not stop a save of the normal limits.
      if (altChanged) {
        for (const key of ['from', 'to'] as const) {
          if (!CLOCK_TIME.test(alt[key])) {
            setProblem({ key, text: BAD_CLOCK_TIME })
            return false
          }
        }
        if (alt.days.length === 0) {
          setProblem({ key: null, text: NO_DAYS })
          return false
        }
      }
    }
    setProblem(null)
    savingRef.current = true
    setBusy(true)
    let limitsApplied = false
    let sent = false
    const typed = edits.current
    try {
      if (legacy === null) {
        // The normal half first, then the alternative half, one request each for what changed.
        if (normalChanged) {
          const answer = await client.saveSpeed({
            download_kib: orNull(parsed.down),
            upload_kib: orNull(parsed.up),
            active_downloads: orNull(parsed.downloads),
            active_seeds: orNull(parsed.seeds),
            active_total: orNull(parsed.total),
          })
          // Edited since the save went out: the answer is what is saved now, and the form keeps what was typed.
          setBase(fromSettings(answer.speed))
          if (edits.current === typed) setValues(fromSettings(answer.speed))
          limitsApplied = true
          sent = true
        }
        if (altChanged && alt !== null) {
          const answer = await client.saveAltSpeed({
            download_kib: parsedAlt.altDownload,
            upload_kib: parsedAlt.altUpload,
            active: altActive,
            schedule: {
              enabled: alt.enabled,
              from: alt.from,
              to: alt.to,
              days: [...alt.days],
            },
          })
          if (typeof answer?.alt_speed === 'object' && answer.alt_speed !== null) {
            if (edits.current === typed) setAlt(fromAlt(answer.alt_speed))
            setAltBase(fromAlt(answer.alt_speed))
            setAltActive(answer.alt_speed.active)
          }
          sent = true
        }
      } else {
        // A rate still showing the text it was filled with goes back as the exact bytes, never the
        // rounded KiB/s, so saving the queue never rewrites a limit the person did not touch.
        const rate = (kibs: number, shown: string, original: number, current: string): number | null =>
          current === shown ? (original > 0 ? original : null) : kibs ? kibs * 1024 : null
        const down = rate(parsed.down, base.down, legacy.down, values.down)
        const up = rate(parsed.up, base.up, legacy.up, values.up)
        const queue = {
          ...legacy.queue,
          active_downloads: orNull(parsed.downloads),
          active_seeds: orNull(parsed.seeds),
          active_limit: orNull(parsed.total),
        }
        await client.setSessionLimits(down, up)
        limitsApplied = true
        sent = true
        setLegacy({ queue: legacy.queue, down: down ?? 0, up: up ?? 0 })
        setBase({ ...base, down: values.down, up: values.up })
        await client.setQueueSettings(queue)
        setLegacy({ queue, down: down ?? 0, up: up ?? 0 })
        setBase(values)
      }
      // An untouched form sends nothing and shows nothing; neither does one edited while the save was out.
      if (sent && edits.current === typed) setSaved(true)
      return true
    } catch (cause) {
      const reason = errorMessage(cause)
      setProblem({
        key: null,
        text:
          limitsApplied && legacy === null
            ? `The speed limits were applied; the alternative limits were not: ${reason}`
            : limitsApplied
              ? `The speed limits were applied; the queue counts were not: ${reason}`
              : reason,
      })
      return false
    } finally {
      savingRef.current = false
      setBusy(false)
    }
  }

  useSectionDirty(dirty, save)

  if (values === null) {
    return loadFailed === null ? (
      <p className="text-[13px] text-muted">Loading...</p>
    ) : (
      <Banner tone="danger">{loadFailed}</Banner>
    )
  }

  /** Every edit: the form no longer is what was saved. */
  function touched(): void {
    edits.current += 1
    setSaved(false)
  }

  function field({ key, label }: { key: Key; label: string }) {
    return (
      <TextField
        key={key}
        label={label}
        inputMode="numeric"
        className="font-mono"
        value={values![key]}
        aria-invalid={problem?.key === key}
        onChange={(event) => {
          setValues({ ...values!, [key]: event.target.value })
          touched()
        }}
      />
    )
  }

  function altField({ key, label }: { key: AltKey; label: string }) {
    const fieldKey = key === 'altDownload' ? 'download' : 'upload'
    return (
      <TextField
        key={key}
        label={label}
        inputMode="numeric"
        className="font-mono"
        value={alt![fieldKey]}
        aria-invalid={problem?.key === key}
        onChange={(event) => {
          setAlt({ ...alt!, [fieldKey]: event.target.value })
          touched()
        }}
      />
    )
  }

  return (
    <form
      className="flex max-w-md flex-col gap-3"
      onSubmit={(event) => {
        event.preventDefault()
        void save()
      }}
    >
      {legacy !== null && <Banner>{TOO_OLD}</Banner>}
      {RATES.map(field)}
      <h3 className="mt-2 text-[14px] font-medium text-strong">Queue</h3>
      {COUNTS.map(field)}
      {alt !== null && (
        <>
          <h3 className="mt-2 text-[14px] font-medium text-strong">Alternative limits</h3>
          {ALT_RATES.map(altField)}
          <h3 className="mt-2 text-[14px] font-medium text-strong">Schedule</h3>
          <label className="flex items-center gap-2 text-[13px] text-body">
            <input
              type="checkbox"
              checked={alt.enabled}
              onChange={(event) => {
                setAlt({ ...alt, enabled: event.target.checked })
                touched()
              }}
              className="h-4 w-4 accent-accent"
            />
            Switch on a schedule
          </label>
          <div className="flex gap-3">
            <div className="min-w-0 flex-1">
              <TextField
                label="From"
                type="time"
                value={alt.from}
                aria-invalid={problem?.key === 'from'}
                onChange={(event) => {
                  setAlt({ ...alt, from: event.target.value })
                  touched()
                }}
              />
            </div>
            <div className="min-w-0 flex-1">
              <TextField
                label="To"
                type="time"
                value={alt.to}
                aria-invalid={problem?.key === 'to'}
                onChange={(event) => {
                  setAlt({ ...alt, to: event.target.value })
                  touched()
                }}
              />
            </div>
          </div>
          <fieldset className="flex flex-wrap gap-2">
            <legend className="sr-only">Days</legend>
            {DAYS.map((day) => (
              <label key={day} className="flex items-center gap-1.5 text-[13px] text-body">
                <input
                  type="checkbox"
                  checked={alt.days.includes(day)}
                  onChange={(event) => {
                    const checked = event.target.checked
                    setAlt({
                      ...alt,
                      days: checked ? DAYS.filter((d) => [...alt.days, day].includes(d)) : alt.days.filter((d) => d !== day),
                    })
                    touched()
                  }}
                  className="h-4 w-4 accent-accent"
                />
                {DAY_LABELS[day]}
              </label>
            ))}
          </fieldset>
        </>
      )}
      <p className="text-[12px] text-muted">0 or nothing means unlimited</p>
      {problem !== null && (
        <p role="alert" className="text-[13px] text-error">
          {problem.text}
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
